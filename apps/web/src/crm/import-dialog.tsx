// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, FieldRow, FileDrop, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Stepper, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { Fragment, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { track } from '../api/analytics.ts';
import { dateOrderOf, writtenDate, type LocalDate } from '@mados/shared/local-time';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useBootSession } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import { useUnitPrice } from '../account/selling-parts.tsx';
import { RecordLinkText } from '../records/page/side-cards.tsx';
import { DateInput } from '../shared/date-input.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { parseCsv as parse, readable } from '../shared/csv-text.ts';
import { TagsPicker } from '../shared/tag-picker.tsx';

export interface ImportTarget {
  key: string;
  label: string;
  aliases?: readonly string[];
  standsInFor?: string;
  unless?: readonly string[];
  along?: string;
  date?: true;
  many?: true;
  textField?: string;
  optOut?: true;
  channel?: string;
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
  rejections?: { row: number; name: string; reason: string }[];
  warnedRows?: { row: number; name: string; warnings: string[] }[];
  updatedRows?: { row: number; id: string; name: string }[];
  warnings?: string[];
  verification?: ImportVerification | null;
}

interface OptOuts {
  no: Record<string, string[]>;
  stops: Record<string, string>;
  asks: Record<string, string>;
  warns: string[];
}

interface Agreement {
  who?: 'yes' | 'no' | 'some';
  ticked: string[];
  stop?: string;
}

interface ImportCheck {
  known: { row: number; name: string; by: 'phone' | 'email'; contactId: string; contactName: string }[];
  workflows: { id: string; name: string; people: number }[];
  visitsUntil?: boolean;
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
  tools: { start: string; check?: string; get?: string; cancel?: string };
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
const MOST_ANSWERS = 100_000;
const SHOWN_ROWS = 100;

const simple = (text: string) => text.toLowerCase().normalize('NFKD').replace(/[^\p{L}\p{N}]/gu, '');
const marked = (text: string) => text.toLowerCase().normalize('NFKD').replace(/[^\p{L}\p{N}\p{Sc}+#%<>=]/gu, '');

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

const LINES_ABOVE = 10;

function fromNames(rows: string[][]): string[][] {
  let above = 0;
  for (const [at, cells] of rows.slice(0, LINES_ABOVE).entries()) {
    const filled = cells.filter((cell) => cell.trim() !== '').length;
    if (filled > 1) return filled > 2 || above === 0 || above === cells.length ? rows.slice(at) : rows;
    if (filled === 1) above = cells.length;
  }
  return rows;
}

const VISITS = [
  { key: 'visits.left', label: 'crm.import.visitsLeft', aliases: ['Visits Left', 'Visits Remaining', 'Remaining Visits', 'Sessions Left', 'Sessions Remaining', 'Remaining Sessions', 'Classes Left', 'Classes Remaining', 'Credits Left', 'Credits Remaining', 'Remaining'] },
  { key: 'visits.pack', label: 'crm.import.visitsPack', along: 'visits.left', aliases: ['Pack', 'Class Pack', 'Pass', 'Pass Name', 'Package', 'Package Name', 'Pricing Option', 'Membership', 'Membership Name'] },
  { key: 'visits.until', label: 'crm.import.visitsUntil', along: 'visits.left', date: true, aliases: ['Expiration Date', 'Expiry Date', 'Expiration', 'Expiry', 'Expires', 'Expires On', 'Valid Until'] },
] as const;
const plainCell = (cell: string) => cell.replace(/^'(?=[ \u00a0"]*[=+\-@\t\r])/, '');

function saidIn(all: readonly string[][], column: string): string[][] {
  const indexes = (all[0] ?? []).flatMap((heading, i) => (heading.trim() === column.trim() ? [i] : []));
  return all.slice(1).map((row) => indexes.map((i) => plainCell(row[i] ?? '').trim()).filter((answer) => answer !== ''));
}

function answersIn(all: readonly string[][], column: string): { answer: string; count: number }[] {
  const found = new Map<string, { answer: string; count: number }>([['', { answer: '', count: 0 }]]);
  for (const said of saidIn(all, column)) {
    for (const [key, answer] of new Map((said.length > 0 ? said : ['']).map((x) => [x.toLowerCase(), x]))) {
      const same = found.get(key);
      if (same) same.count += 1;
      else found.set(key, { answer, count: 1 });
    }
  }
  return [...found.values()].filter((x) => x.count > 0).sort((a, b) => Number(a.answer === '') - Number(b.answer === '') || b.count - a.count);
}

export function guessMapping(header: readonly string[], targets: readonly ImportTarget[]): Record<string, string> {
  const names = (column: string, x: ImportTarget) => {
    if (simple(column) === '') return false;
    const same = x.aliases ? simple : marked;
    return [x.label, x.key, ...(x.aliases ?? [])].some((name) => same(name) === same(column));
  };
  const named = new Set(targets.filter((x) => header.some((column) => names(column, x))).map((x) => x.key));
  const taken = new Set<string>();
  return Object.fromEntries(
    header.map((column) => {
      let found = targets.find((x) => (x.optOut || !taken.has(x.key)) && names(column, x) && !x.unless?.some((key) => named.has(key)) && (x.along === undefined || named.has(x.along)));
      const instead = found?.standsInFor;
      if (instead !== undefined && !named.has(instead) && !taken.has(instead)) found = targets.find((x) => x.key === instead) ?? found;
      if (found && !found.many) taken.add(found.key);
      return [column, found?.key ?? NONE];
    }),
  );
}

function longDate(date: LocalDate | 'ambiguous' | null, locale: string): string {
  return date === null || date === 'ambiguous' ? '' : new Intl.DateTimeFormat(locale, { dateStyle: 'long', timeZone: 'UTC' }).format(new Date(`${date}T00:00:00Z`));
}

interface ColumnDates {
  filled: number;
  dates: boolean;
  orders: Set<'dmy' | 'mdy'>;
  ambiguous: string | null;
}

function columnDates(all: readonly string[][]): ColumnDates[] {
  const columns = (all[0] ?? []).map((): ColumnDates => ({ filled: 0, dates: true, orders: new Set(), ambiguous: null }));
  for (const row of all.slice(1)) {
    columns.forEach((column, i) => {
      const cell = (row[i] ?? '').trim();
      if (cell === '') return;
      column.filled += 1;
      const read = writtenDate(cell, null);
      if (read === null) column.dates = false;
      else if (read === 'ambiguous') column.ambiguous ??= cell;
      else if (writtenDate(cell, 'mdy') === null) column.orders.add('dmy');
      else if (writtenDate(cell, 'dmy') === null) column.orders.add('mdy');
    });
  }
  return columns;
}

async function base64Of(file: File): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
}

function AgreementQuestion(props: {
  column: string;
  given: Agreement;
  stop: string;
  channels: readonly ImportTarget[];
  answers: readonly { answer: string; count: number }[];
  stopped: number | null;
  unsaved: boolean;
  onChange: (change: Partial<Agreement>) => void;
  onStop: (stop: string) => void;
}) {
  const { t, format } = useApp();
  const { column, given, answers, stopped } = props;
  const empty = answers.filter((x) => x.answer === '');
  const filled = answers.filter((x) => x.answer !== '');
  const channel = props.channels.find((x) => x.key === props.stop)?.channel ?? '';
  return (
    <div className="flex flex-col gap-2 pt-2">
      <p className="text-body-medium text-text">{t('crm.import.agreed')}</p>
      <div className="flex flex-wrap gap-2">
        <Select value={given.who ?? ''} onValueChange={(who) => props.onChange({ who: who as 'yes' | 'no' | 'some' })}>
          <SelectTrigger className="w-64 max-sm:w-full" aria-label={`${column}: ${t('crm.import.agreed')}`} data-testid="import-agreed-who">
            <SelectValue placeholder={t('records.field.choose')} />
          </SelectTrigger>
          <SelectContent>
            {(['yes', 'no', 'some'] as const).map((who) => (
              <SelectItem key={who} value={who}>
                {t(`crm.import.agreed.${who}`)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={props.stop} onValueChange={props.onStop}>
          <SelectTrigger className="w-56 max-sm:w-full" aria-label={`${column}: ${t('crm.import.agreed.about')}`} data-testid="import-agreed-about">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {props.channels.map((x) => (
              <SelectItem key={x.key} value={x.key}>
                {x.channel}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      {given.who === 'some' ? (
        <fieldset className="flex max-h-48 flex-col gap-1 overflow-y-auto" data-testid="import-agreed-answers">
          <legend className="pb-1 text-small text-text-secondary">{t('crm.import.agreed.tick')}</legend>
          {[...filled.slice(0, SHOWN_ROWS), ...empty].map(({ answer, count }) => (
            <label key={answer} className="flex items-center gap-2 text-small text-text">
              <Checkbox checked={given.ticked.includes(answer)} onCheckedChange={(on) => props.onChange({ ticked: on === true ? [...given.ticked, answer] : given.ticked.filter((one) => one !== answer) })} />
              {t('crm.import.agreed.answer', { column, answer: answer || t('crm.import.agreed.empty'), count: format.number(count) })}
            </label>
          ))}
          {filled.length > SHOWN_ROWS ? <p className="text-small text-text-secondary">{t('crm.import.agreed.more', { count: format.number(filled.length - SHOWN_ROWS) })}</p> : null}
        </fieldset>
      ) : null}
      {stopped === null ? null : (
        <p className="text-small text-text" role="status" data-testid="import-agreed-stopped">
          {t(props.stop === 'dnd' ? 'crm.import.agreed.stopped' : 'crm.import.agreed.stoppedOn', { channel, count: format.number(stopped) })}
        </p>
      )}
      {props.unsaved ? <p className="text-small text-text-secondary">{t('crm.import.agreed.notSaved')}</p> : null}
    </div>
  );
}

export function ImportDialog({ config, open, onClose }: { config: ImportConfig; open: boolean; onClose: () => void }) {
  const { t, format } = useApp();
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
  const [busy, setBusy] = useState(false);
  const [check, setCheck] = useState<ImportCheck | null>(null);
  const [checked, setChecked] = useState(true);
  const [same, setSame] = useState<number[]>([]);
  const [cancelling, setCancelling] = useState(false);
  const [verifyEmails, setVerifyEmails] = useState(false);
  const [all, setAll] = useState<string[][] | null>(null);
  const [toDates, setToDates] = useState<string[]>([]);
  const [agreements, setAgreements] = useState<Record<string, Agreement>>({});
  const [optOuts, setOptOuts] = useState<OptOuts | null>(null);
  const countryOrder = dateOrderOf(useBootSession().data?.country);
  const knownOrder = countryOrder === 'dmy' || countryOrder === 'mdy' ? countryOrder : null;
  const [dateOrder, setDateOrder] = useState<'dmy' | 'mdy' | null>(knownOrder);
  const asksDateOrder = config.options !== 'none';
  const settings = useToolQuery('contacts.settings.get', open && config.options === 'contacts' ? {} : null);
  const { may, probe } = useMay(['custom-fields.update', 'memberships.visits.adjust'], { failedIsNone: true });
  const bringsVisits = open && config.options === 'contacts' && may !== undefined && mayShow(may, 'memberships.visits.adjust');
  const sellsVisits = useToolQuery('memberships.visits.list', bringsVisits ? {} : null).data?.sold === true;
  const [visitsUntil, setVisitsUntil] = useState('');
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
    setVerifyEmails(false);
    setToDates([]);
    setAgreements({});
    setDateOrder(knownOrder);
    setCheck(null);
    setSame([]);
    setVisitsUntil('');
  }, [open, knownOrder]);

  const targets = useMemo<ImportTarget[]>(
    () => [
      ...config.standard,
      ...(sellsVisits ? VISITS.map((x): ImportTarget => ({ ...x, label: t(x.label) })) : []),
      ...(fieldsQuery.data?.fields ?? [])
        .filter((f) => f.type !== 'calculated' && !config.standard.some((s) => s.key === f.key))
        .map((f): ImportTarget => ({ key: f.key, label: f.name, ...(f.type === 'date' ? { date: true } : f.type === 'text' ? { textField: f.id } : {}) })),
    ],
    [config.standard, config.options, fieldsQuery.data, sellsVisits, t],
  );
  const asksStops = targets.some((x) => x.optOut);
  useEffect(() => {
    setAll(null);
    if (!file) return;
    let stale = false;
    void file
      .text()
      .then((text): string[][] => fromNames(parse(text, { relax_column_count: true, relax_quotes: asksStops, skip_empty_lines: true, bom: true })))
      .catch((error: unknown): string[][] => {
        if (!stale && asksStops) setProblem((error as Error).message);
        return [];
      })
      .then((read) => (stale ? undefined : setAll(read)));
    return () => {
      stale = true;
    };
  }, [file]);

  const header = rows[0] ?? [];
  useEffect(() => {
    if (!sellsVisits || !rows[0]) return;
    const guessed = Object.entries(guessMapping(rows[0], targets)).filter(([, key]) => key.startsWith('visits.'));
    setMapping((m) => ({ ...m, ...Object.fromEntries(guessed.filter(([column]) => (m[column] ?? NONE) === NONE)) }));
  }, [sellsVisits]);
  const samples = header.map((_, i) => rows.slice(1).flatMap((r) => r[i] || []).join(', '));
  const read = useMemo(() => columnDates(all ?? []), [all]);
  const optsOut = (column: string) => targets.some((x) => x.key === mapping[column] && x.optOut);
  const answers = useMemo(() => Object.fromEntries(asksStops ? (all?.[0] ?? []).map((column) => [column, answersIn(all ?? [], column)]) : []), [all, asksStops]);
  useEffect(() => {
    setOptOuts(null);
    if (!open || Object.keys(answers).length === 0) return;
    let stale = false;
    void api
      .callNamed<OptOuts>('contacts.import.answers', { columns: Object.fromEntries(Object.entries(answers).map(([column, given]) => [column, given.slice(0, MOST_ANSWERS).flatMap((x) => x.answer || [])])) })
      .then((found) => (stale ? undefined : setOptOuts(found)))
      .catch((error: unknown) => (stale ? undefined : setProblem((error as Error).message)));
    return () => {
      stale = true;
    };
  }, [open, answers]);
  const alike = (column: string) => header.filter((other) => other.trim() === column.trim());
  const agreementOn = (column: string): Agreement => agreements[column.trim()] ?? { ticked: [] };
  const stopOf = (column: string) => {
    const [chosen, other] = new Set(alike(column).filter(optsOut).map((x) => mapping[x]));
    return other !== undefined ? 'dnd' : (chosen ?? agreementOn(column).stop ?? alike(column).map((x) => optOuts?.asks[x]).find((x) => x !== undefined));
  };
  const agree = (column: string, change: Partial<Agreement>) => setAgreements((given) => ({ ...given, [column.trim()]: { ...agreementOn(column), ...change } }));
  const chooseStop = (column: string, stop: string) => {
    agree(column, { stop });
    setMapping((m) => ({ ...m, ...Object.fromEntries(alike(column).filter(optsOut).map((x) => [x, stop])) }));
  };
  const unanswered = (column: string) => stopOf(column) !== undefined && (agreementOn(column).who === undefined || (agreementOn(column).who === 'some' && agreementOn(column).ticked.length === 0));
  const stopping = (column: string) => (stopOf(column) === undefined || unanswered(column) || agreementOn(column).who === 'yes' ? undefined : agreementOn(column).who === 'no' ? [] : agreementOn(column).ticked);
  const counts = (column: string) => {
    const agreed = stopping(column) && new Set(stopping(column)?.map((answer) => answer.toLowerCase()));
    const no = new Set(unanswered(column) || !optOuts?.warns.includes(column) ? [] : optOuts.no[column]?.map((answer) => answer.toLowerCase()));
    const result = { stopped: 0, saidNo: 0 };
    if (stopOf(column) === undefined) return result;
    for (const said of saidIn(all ?? [], column)) {
      const answers = (said.length > 0 ? said : ['']).map((answer) => answer.toLowerCase());
      if (agreed && answers.some((answer) => !agreed.has(answer))) result.stopped += 1;
      else if (answers.some((answer) => no.has(answer))) result.saidNo += 1;
    }
    return result;
  };
  const fieldOf = (column: string) => (optsOut(column) || stopping(column) ? NONE : (mapping[column] ?? NONE));
  const messagedAnyway = [...new Set(header)].filter((column) => stopOf(column) !== undefined && agreementOn(column).who === 'yes');
  const asksHere = (column: string, index: number) => stopOf(column) !== undefined && header.findIndex((other) => other.trim() === column.trim()) === index;
  const questions = header.flatMap((column, index) => (asksHere(column, index) ? [{ column, ...counts(column) }] : []));
  const countsOf = (column: string) => questions.find((x) => x.column === column);
  const stopLeft = (column: string) => t('crm.import.stopLeft', { column: column.trim(), count: format.number(countsOf(column)?.saidNo ?? 0) });
  const shownColumns = header.map((column, index) => ({ column, index })).sort((a, b) => Number(optOuts?.asks[b.column] !== undefined) - Number(optOuts?.asks[a.column] !== undefined));
  const allDates = (index: number) => asksDateOrder && read[index]?.dates === true && read[index].filled > 0;
  const textFieldOf = (column: string, index: number) => (allDates(index) ? targets.find((x) => x.key === fieldOf(column))?.textField : undefined);
  const convertible = (column: string, index: number) => may !== undefined && mayShow(may, 'custom-fields.update') && textFieldOf(column, index) !== undefined;
  const converts = (column: string, index: number) => toDates.includes(fieldOf(column)) && convertible(column, index);
  const dateColumns = asksDateOrder
    ? header.flatMap((column, i) => {
        const key = fieldOf(column);
        const dates = key === NEW_FIELD ? allDates(i) : targets.some((x) => x.key === key && x.date === true) || converts(column, i);
        return dates && read[i] ? [read[i]] : [];
      })
    : [];
  const proven = [...new Set(dateColumns.flatMap((c) => [...c.orders]))];
  const ambiguous = proven.length === 1 ? null : (dateColumns.find((c) => c.ambiguous !== null)?.ambiguous ?? null);
  const order = proven.length === 1 ? proven[0] : ambiguous === null ? null : dateOrder;
  const emailIndex = header.findIndex((column) => fieldOf(column) === 'email');
  const emailCount = canVerify && all !== null && emailIndex >= 0 ? (read[emailIndex]?.filled ?? 0) : null;

  const choose = async (files: File[]) => {
    let chosen = files[0];
    if (!chosen) return;
    setProblem(null);
    try {
      chosen = await readable(chosen);
      if (config.maxBytes && chosen.size > config.maxBytes) throw new Error(config.fileHint ?? t('crm.import.problem'));
      const head = await chosen.slice(0, config.maxBytes ?? 64 * 1024).text();
      const parsed = fromNames(parse(head, { to: LINES_ABOVE + SAMPLE_ROWS + 1, relax_column_count: true, skip_empty_lines: true, bom: true })).slice(0, SAMPLE_ROWS + 1);
      if (!parsed[0]?.length) throw new Error(t('crm.import.noHeader'));
      setFile(chosen);
      setRows(parsed);
      setAgreements({});
      setToDates([]);
      const guessed = guessMapping(parsed[0], targets);
      const last = rememberedMapping(place, config.kind, parsed[0]);
      const known = (key: string | undefined) => key === NONE || key === NEW_FIELD || targets.some((x) => x.key === key);
      const usable = last !== null && parsed[0].every((column) => known(last[column]));
      const made = (column: string) => targets.find((x) => !config.standard.some((s) => s.key === x.key) && x.label.trim().toLowerCase() === column.trim().toLowerCase())?.key;
      const again = (column: string, key: string | undefined) => (key !== NEW_FIELD ? (key ?? NONE) : (made(column) ?? (config.newFields ? NEW_FIELD : NONE)));
      setMapping(usable ? Object.fromEntries(parsed[0].map((column) => [column, again(column, last[column])])) : guessed);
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
    let rowsSaid: Pick<ImportResult, 'rejections' | 'warnedRows' | 'updatedRows' | 'warnings'> = started.warnings ? { warnings: started.warnings } : {};
    if (get && config.rowResults && current.status === 'finished') {
      try {
        const full = await api.callNamed<ImportResult & { results?: { row: number; outcome: string; contactId?: string | null; name?: string | null; reason: string | null; warnings?: string[] }[] }>(get, { id: current.id, results: true });
        const rows = full.results ?? [];
        rowsSaid = {
          ...rowsSaid,
          rejections: rows.filter((r) => r.outcome === 'rejected').map((r) => ({ row: r.row, name: r.name ?? '', reason: r.reason ?? '' })),
          warnedRows: rows.flatMap((r) => (r.outcome !== 'rejected' && r.warnings?.length ? [{ row: r.row, name: r.name ?? '', warnings: r.warnings }] : [])),
          updatedRows: rows.flatMap((r) => (config.kind === 'contact' && r.outcome === 'updated' && r.contactId ? [{ row: r.row, id: r.contactId, name: r.name || t('records.unnamed') }] : [])).slice(0, SHOWN_ROWS),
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

  const sentAs = (column: string, index: number) => {
    const agreed = stopping(column);
    if (agreed) return { stop: stopOf(column), agreed };
    const key = fieldOf(column);
    if (key === NEW_FIELD) return { newField: { name: column.trim(), type: allDates(index) ? 'date' : 'text' } };
    return key === NONE ? null : key;
  };

  const asked = async (chosen: File) => ({
    fileName: chosen.name,
    contentBase64: await base64Of(chosen),
    mapping: Object.fromEntries(header.map((column, i) => [column, sentAs(column, i)])),
    ...(order ? { dateOrder: order } : {}),
  });

  const checkTool = config.tools.check;
  const checking = open && step === 2 && file !== null && checkTool !== undefined;
  useEffect(() => {
    if (!checking || !file) return;
    let stale = false;
    setChecked(false);
    void asked(file)
      .then((input) => api.callNamed<ImportCheck>(checkTool, { ...input, mode, tags, samePerson: same }))
      .then((found) => (stale ? undefined : setCheck(found)))
      .catch((error: unknown) => (stale ? undefined : setProblem((error as Error).message)))
      .finally(() => (stale ? undefined : setChecked(true)));
    return () => {
      stale = true;
    };
  }, [checking, file, mode, tags, order, same]);
  const asksDay = check?.visitsUntil === true;
  const samePerson = same.filter((row) => check?.known.some((k) => k.row === row));

  const start = async () => {
    if (!file) return;
    setBusy(true);
    setProblem(null);
    try {
      const options =
        config.options === 'contacts'
          ? { mode, tags, ...(samePerson.length > 0 ? { samePerson } : {}), ...(asksDay ? { visitsUntil } : {}), ...(messagedAnyway.length > 0 ? { messageAnyway: messagedAnyway } : {}), ...(canVerify && verifyEmails ? { verifyEmails: true } : {}) }
          : config.options === 'update-existing'
            ? { updateExisting }
            : {};
      rememberMapping(place, config.kind, header, mapping);
      const dated = order ? { dateOrder: order } : {};
      for (const id of new Set(header.flatMap((column, i) => (converts(column, i) ? [textFieldOf(column, i) ?? ''] : [])))) await api.call('custom-fields.update', { id, type: 'date', ...dated });
      const started = await api.callNamed<ImportResult>(config.tools.start, {
        ...config.scope,
        ...(await asked(file)),
        ...options,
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

  const mapped = header.filter((column) => fieldOf(column) !== NONE || stopping(column)).length;
  const said = (row: number, name: string, reason: string) => (name === '' ? t('crm.import.rowReason', { row: format.number(row), reason }) : t('crm.import.rowNamed', { row: format.number(row), name, reason }));
  const steps = [t('crm.import.step.file'), t('crm.import.step.map'), t('crm.import.step.options'), t('crm.import.step.result')];

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={config.title} closeLabel={t('shell.close')} className="max-w-3xl" data-testid="import-dialog">
        <div className="flex flex-col gap-4">
          {probe}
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
              <div className="max-h-96 overflow-y-auto rounded-md border border-border">
                <Table aria-label={t('crm.import.step.map')}>
                  <TableHeader>
                    <tr>
                      <TableHead>{t('crm.import.column')}</TableHead>
                      <TableHead className="max-sm:hidden">{t('crm.import.sample')}</TableHead>
                      <TableHead>{t('crm.import.field')}</TableHead>
                    </tr>
                  </TableHeader>
                  <TableBody>
                    {shownColumns.map(({ column, index }) => (
                      <Fragment key={`${column}-${index}`}>
                      <TableRow data-testid="import-column" data-column={column}>
                        <TableCell className="text-body-medium max-sm:max-w-28 max-sm:whitespace-normal">
                          {column}
                          <span className="block truncate text-small text-text-secondary sm:hidden">{samples[index]}</span>
                        </TableCell>
                        <TableCell className="max-w-48 truncate text-text-secondary max-sm:hidden">{samples[index]}</TableCell>
                        <TableCell>
                          <Select value={mapping[column] ?? NONE} onValueChange={(key) => setMapping((m) => ({ ...m, [column]: key }))}>
                            <SelectTrigger className="w-56 max-sm:w-44" aria-label={t('crm.import.fieldFor', { column })}>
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
                          {mapping[column] === NEW_FIELD ? <p className="pt-1 text-small text-text-muted">{t(allDates(index) ? 'crm.import.newDateFieldHint' : 'crm.import.newFieldHint', { name: column.trim() })}</p> : null}
                          {convertible(column, index) ? (
                            <label className="flex items-center gap-2 pt-1 text-small text-text">
                              <Checkbox
                                checked={converts(column, index)}
                                onCheckedChange={(on) => setToDates((keys) => [...keys.filter((key) => key !== mapping[column]), ...(on === true ? [mapping[column] ?? NONE] : [])])}
                                data-testid="import-to-date"
                              />
                              {t('crm.import.toDate')}
                            </label>
                          ) : null}
                        </TableCell>
                      </TableRow>
                      {asksHere(column, index) ? (
                        <TableRow data-testid="import-agreed" data-column={column}>
                          <TableCell colSpan={3} className="whitespace-normal">
                            <div className="pb-3">
                            <AgreementQuestion
                              column={column.trim()}
                              given={agreementOn(column)}
                              stop={stopOf(column) ?? ''}
                              channels={targets.filter((x) => x.optOut)}
                              answers={answers[column] ?? []}
                              stopped={stopping(column) ? (countsOf(column)?.stopped ?? 0) : null}
                              unsaved={stopping(column) !== undefined && alike(column).some((x) => !optsOut(x) && (mapping[x] ?? NONE) !== NONE)}
                              onChange={(change) => agree(column, change)}
                              onStop={(stop) => chooseStop(column, stop)}
                            />
                            {countsOf(column)?.saidNo ? <p className="pt-1 text-small text-danger" data-testid="import-stop-left">{stopLeft(column)}</p> : null}
                            </div>
                          </TableCell>
                        </TableRow>
                      ) : null}
                      </Fragment>
                    ))}
                  </TableBody>
                </Table>
              </div>
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={() => setStep(0)}>
                  {t('crm.import.back')}
                </Button>
                <Button variant="primary" disabled={mapped === 0 || (asksStops && optOuts === null) || header.some(unanswered)} onClick={() => setStep(2)} data-testid="import-next">
                  {t('records.bulk.next')}
                </Button>
              </div>
            </>
          ) : null}

          {step === 2 ? (
            <>
              {questions.filter((x) => x.saidNo > 0).map(({ column }) => (
                <Notice key={column} tone="warning" title={stopLeft(column)} data-testid="import-stop-left" />
              ))}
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
                          {t(`crm.import.dateOrder.${order}`, { date: longDate(writtenDate(ambiguous, order), format.dateLocale) })}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
              ) : null}
              {asksDay ? (
                <FieldRow label={t('crm.import.visitsDay')} htmlFor="import-visits-until">
                  <DateInput id="import-visits-until" value={visitsUntil} onDate={setVisitsUntil} data-testid="import-visits-until" />
                </FieldRow>
              ) : null}
              {check?.known.length ? (
                <div className="flex flex-col gap-1" data-testid="import-known">
                  <p className="text-body-medium text-text">{t('crm.import.known')}</p>
                  <ul className="flex max-h-48 flex-col gap-1 overflow-y-auto">
                    {check.known.map((k) => (
                      <li key={k.row}>
                        <label className="flex items-center gap-2 text-body text-text">
                          <Checkbox checked={same.includes(k.row)} onCheckedChange={(on) => setSame((rows) => (on === true ? [...rows, k.row] : rows.filter((row) => row !== k.row)))} />
                          {t(`crm.import.known.${k.by}`, { name: k.name || t('records.unnamed'), known: k.contactName || t('records.unnamed') })}
                        </label>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
              {check?.workflows.length ? (
                <Notice
                  tone="warning"
                  title={t('crm.import.sends')}
                  description={check.workflows.map((w) => t('crm.import.sendsTo', { workflow: w.name, count: w.people })).join(' ')}
                  data-testid="import-sends"
                />
              ) : null}
              {config.options === 'update-existing' ? (
                <label htmlFor="import-update" className="flex items-center gap-2 text-body text-text">
                  <Checkbox id="import-update" checked={updateExisting} onCheckedChange={(v) => setUpdateExisting(v === true)} />
                  {t('crm.import.updateExisting')}
                </label>
              ) : null}
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={() => setStep(1)}>
                  {t('crm.import.back')}
                </Button>
                <Button variant="primary" disabled={busy || all === null || !checked || (ambiguous !== null && dateOrder === null) || (asksDay && visitsUntil === '')} onClick={() => void start()} data-testid="import-start">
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
              {result.warnings?.length ? <Notice tone="warning" title={t('crm.import.skipped')} description={result.warnings.join(' ')} data-testid="import-skipped" /> : null}
              {result.rejections?.length ? (
                <RowList title={t('crm.import.rejectedRows')} count={result.rejections.length} testId="import-rejections">
                  {result.rejections.slice(0, SHOWN_ROWS).map(({ row, name, reason }) => (
                    <li key={row}>{said(row, name, reason)}</li>
                  ))}
                </RowList>
              ) : null}
              {result.updatedRows?.length ? (
                <RowList title={t('crm.import.updatedRows')} count={result.updated} testId="import-updates">
                  {result.updatedRows.map(({ row, id, name }) => (
                    <li key={row} className="flex items-baseline gap-1">
                      {t('crm.import.row', { row: format.number(row) })} <RecordLinkText kind={config.kind} id={id} name={name} subAccountId={place} />
                    </li>
                  ))}
                </RowList>
              ) : null}
              {result.warnedRows?.length ? (
                <RowList title={t('crm.import.warnedRows')} count={result.warnedRows.length} testId="import-warnings">
                  {result.warnedRows.slice(0, SHOWN_ROWS).flatMap(({ row, name, warnings }) =>
                    warnings.map((warning, i) => <li key={`${row}-${i}`}>{said(row, name, warning)}</li>),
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

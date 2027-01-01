// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Dialog, DialogContent, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Tabs, TabsList, TabsTrigger, Textarea } from '@mados/ui';
import { Check, CheckSquare, ChevronRight, CircleCheck, Clock, Download, Minus, MoreHorizontal, PenLine, Square, Upload } from 'lucide-react';
import { useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from 'react';
import { flushSync } from 'react-dom';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import type { Filled } from './document-kept.ts';
import { CHOICE, pick, PricedLines, PricedTotals, withChosen, type PricedLine } from './priced-lines.tsx';
import { ProseView } from './prose-view.tsx';
import { downloadPdf, fillablesOf, roleColour, type Fillable } from './prose.ts';
import { SignaturePad } from './signature-pad.tsx';

type SignerPage = ToolOutput<'payments.documents.open'>;
type Mark = ToolInput<'payments.documents.sign'>['signature'];
type Values = Record<string, string | boolean>;
export const initialsOf = (name: string) =>
  name
    .split(/\s+/)
    .filter((w) => w !== '')
    .map((w) => [...w][0]?.toUpperCase() ?? '')
    .join('')
    .slice(0, 6);

function missing(f: Fillable, values: Values, signature: Mark | null, initials: Mark | null): boolean {
  switch (f.kind) {
    case 'signature':
      return signature === null;
    case 'initials':
      return initials === null && !(signature?.kind === 'typed' && initialsOf(signature.value) !== '');
    case 'date':
      return false;
    case 'checkbox':
      return f.required && values[f.id] !== true;
    default:
      return f.required && String(values[f.id] ?? '').trim() === '';
  }
}

const asked = (f: Fillable) => f.kind === 'signature' || f.kind === 'initials' || (f.kind !== 'date' && f.required);

const holds = (f: Fillable, values: Values, signature: Mark | null, initials: Mark | null) =>
  f.kind === 'date' ? true : f.kind === 'signature' || f.kind === 'initials' ? !missing({ ...f, required: true }, values, signature, initials) : f.kind === 'checkbox' ? values[f.id] === true : String(values[f.id] ?? '').trim() !== '';

const elementOf = (id: string) => document.querySelector<HTMLElement>(`[data-field-id="${CSS.escape(id)}"]`);

const reducedMotion = () => typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

export function stillToSign(doc: SignerPage['document'], you: SignerPage['you'], t: (key: MessageKey) => string): string[] {
  const roles = doc.recipients
    .filter((r) => r.contactId !== you.contactId && r.role !== 'viewer' && r.status !== 'signed' && r.status !== 'declined')
    .map((r) => (r.as !== null && r.as.trim() !== '' ? r.as : t(r.role === 'approver' ? 'money.signing.anApprover' : 'money.signing.anotherSigner')));
  if (doc.business && doc.business.signedAt === null) roles.push(doc.business.role);
  return [...new Set(roles)];
}

export function ProseSigning({
  page,
  filled: { values, signature, initials, chosen: ticked },
  onFill,
  mustPick,
  canSign,
  busy,
  error,
  payment,
  notices,
  onDownload,
  onSign,
  onDecline,
}: {
  page: SignerPage;
  filled: Filled;
  onFill: (part: Partial<Filled>) => void;
  mustPick: boolean;
  canSign: boolean;
  busy: boolean;
  error: string | null;
  payment: ReactNode;
  notices: ReactNode;
  onDownload: (() => void) | null;
  onSign: () => void;
  onDecline: () => void;
}) {
  const { t, format } = useApp();
  const chosen = useMemo(() => new Set(ticked), [ticked]);
  const offered = page.priced?.lines ?? [];
  const choosing = canSign && page.you.chooses;
  const [adopting, setAdopting] = useState<'signature' | 'initials' | null>(null);
  const [finishing, setFinishing] = useState(false);
  const [picked, setCurrent] = useState<string | null>(null);
  const current = canSign ? picked : null;
  const [markerTop, setMarkerTop] = useState<number | null>(null);
  const [brokenLogo, setBrokenLogo] = useState<string | null>(null);
  const sheet = useRef<HTMLElement>(null);
  const primary = useRef<HTMLButtonElement>(null);
  const advanceAfterAdopt = useRef(false);
  const adopted = useRef(false);
  const movedAfterAdopt = useRef(false);
  const focusAfterReview = useRef<string | null>(null);
  const roles = useMemo(() => [...new Set(page.signingFields.map((f) => f.role))], [page.signingFields]);
  const reading = useMemo(() => fillablesOf(page.content).map((f) => f.id), [page.content]);
  const mine = useMemo(() => {
    const own = canSign && page.you.as !== null ? page.signingFields.filter((f) => f.role === page.you.as) : [];
    const at = (f: Fillable) => {
      const i = reading.indexOf(f.id);
      return i === -1 ? reading.length : i;
    };
    return [...own].sort((a, b) => at(a) - at(b));
  }, [canSign, page.you.as, page.signingFields, reading]);
  const todo = mine.filter((f) => missing(f, values, signature, initials));
  const bareSign = canSign && !mine.some((f) => f.kind === 'signature');
  const total = mine.filter(asked).length + (bareSign ? 1 : 0) + (choosing && offered.some((l) => l.pickOne) ? 1 : 0);
  const done = total - todo.length - (bareSign && signature === null ? 1 : 0) - (mustPick ? 1 : 0);
  const started = signature !== null || Object.keys(values).length > 0 || ticked.length > 0 || current !== null;
  const today = format.date(new Date());
  const approver = page.you.role === 'approver';

  const go = (f: Fillable | undefined) => {
    if (!f) return;
    setCurrent(f.id);
    const el = elementOf(f.id);
    el?.scrollIntoView({ behavior: reducedMotion() ? 'auto' : 'smooth', block: 'center' });
    el?.focus({ preventScroll: true });
    if (f.kind === 'signature' && signature === null) {
      advanceAfterAdopt.current = true;
      setAdopting('signature');
    }
    if (f.kind === 'initials' && missing(f, values, signature, initials)) {
      advanceAfterAdopt.current = true;
      setAdopting(signature === null ? 'signature' : 'initials');
    }
  };

  const nextTodo = () => {
    const at = current === null ? -1 : mine.findIndex((f) => f.id === current);
    return todo.find((f) => mine.indexOf(f) > at) ?? todo[0];
  };
  const goChoice = () => {
    setCurrent(CHOICE);
    const el = elementOf(CHOICE);
    el?.scrollIntoView({ behavior: reducedMotion() ? 'auto' : 'smooth', block: 'center' });
    el?.querySelector('input')?.focus({ preventScroll: true });
  };
  const goNext = () => (choosing && (!started || todo.length === 0) ? goChoice() : go(nextTodo()));
  const afterAdopt = () => {
    const next = nextTodo();
    if (next) go(next);
    else primary.current?.focus();
  };
  const afterAdoptRef = useRef(afterAdopt);
  afterAdoptRef.current = afterAdopt;
  useLayoutEffect(() => {
    if (adopting !== null || !adopted.current) return;
    adopted.current = false;
    if (!advanceAfterAdopt.current) return;
    advanceAfterAdopt.current = false;
    movedAfterAdopt.current = true;
    afterAdoptRef.current();
  }, [adopting]);

  const onEnter = (f: Fillable) => (e: KeyboardEvent) => {
    if (e.key !== 'Enter' || e.shiftKey || e.nativeEvent.isComposing) return;
    e.preventDefault();
    const at = mine.findIndex((x) => x.id === f.id);
    const after = mine.slice(at + 1).find((x) => x.kind !== 'date' && missing(x, values, signature, initials)) ?? mine.slice(at + 1).find((x) => x.kind !== 'date');
    if (after && (after.kind === 'text' || after.kind === 'dropdown' || after.kind === 'checkbox')) go(after);
    else primary.current?.focus();
  };

  const markerFor = current ?? (choosing ? CHOICE : (todo[0]?.id ?? null));
  const markerField = mine.find((f) => f.id === markerFor);
  const markerSays = markerField ? (markerField.kind === 'signature' ? 'money.signing.markerSign' : markerField.kind === 'initials' ? 'money.signing.markerInitial' : 'money.signing.markerFill') : offered.some((l) => l.pickOne) ? 'money.estimatePage.pickOne' : 'money.estimatePage.extras';
  useLayoutEffect(() => {
    const measure = () => {
      const box = sheet.current;
      const el = markerFor === null ? null : elementOf(markerFor);
      if (!box || !el) return setMarkerTop(null);
      const a = box.getBoundingClientRect();
      const b = el.getBoundingClientRect();
      setMarkerTop(Math.round(b.top - a.top + b.height / 2));
    };
    measure();
    const watch = typeof ResizeObserver === 'function' && sheet.current ? new ResizeObserver(measure) : null;
    if (watch && sheet.current) watch.observe(sheet.current);
    window.addEventListener('resize', measure);
    return () => {
      watch?.disconnect();
      window.removeEventListener('resize', measure);
    };
  }, [markerFor, values, signature, initials, ticked]);

  const mark = (m: Mark | null, small: boolean) =>
    m === null ? null : m.kind === 'drawn' ? <img src={m.value} alt="" className={cn('w-auto', small ? 'h-8' : 'h-12')} /> : <span className={cn('font-signature font-regular', small ? 'text-title-sm' : 'text-title-xl')}>{m.value}</span>;

  const labelOf = (f: Fillable) => f.label.trim() || t(`money.docEditor.kind.${f.kind}` as MessageKey);
  const open = page.closed === null && !['completed', 'declined', 'withdrawn', 'expired'].includes(page.document.status);
  const waiting = new Set(open ? stillToSign(page.document, page.you, t) : []);
  const waitsAt = useMemo(() => {
    const out = new Map<string, string>();
    for (const f of fillablesOf(page.content)) if (page.filled[f.id] === undefined && !out.has(f.role)) out.set(f.role, f.id);
    return out;
  }, [page.content, page.filled]);
  const nameOf = (f: Fillable) => (asked(f) ? t('money.signing.requiredField', { label: labelOf(f) }) : labelOf(f));

  const field = (f: Fillable): ReactNode => {
    const ours = mine.some((x) => x.id === f.id);
    const local: (typeof page.filled)[string] | undefined =
      !canSign && signature !== null && page.you.as !== null && f.role === page.you.as
        ? f.kind === 'signature'
          ? signature.kind === 'drawn'
            ? { image: signature.value }
            : { text: signature.value }
          : f.kind === 'initials'
            ? initials?.kind === 'drawn'
              ? { image: initials.value }
              : { text: initials?.value ?? (signature.kind === 'typed' ? initialsOf(signature.value) : '') }
            : f.kind === 'checkbox'
              ? { checked: values[f.id] === true }
              : f.kind === 'date'
                ? { at: new Date().toISOString() }
                : typeof values[f.id] === 'string' && values[f.id] !== ''
                  ? { text: String(values[f.id]) }
                  : undefined
        : undefined;
    const filled = page.filled[f.id] ?? local;
    const label = labelOf(f);
    if (!ours) {
      const shown =
        filled?.image !== undefined ? (
          <img src={filled.image} alt="" className="h-10 w-auto" />
        ) : filled?.text !== undefined ? (
          <span className={f.kind === 'signature' || f.kind === 'initials' ? 'font-signature font-regular text-title-sm' : ''}><bdi>{filled.text}</bdi></span>
        ) : filled?.checked !== undefined ? (
          <>
            <Icon icon={filled.checked ? CheckSquare : Square} size="sm" /> {label}
          </>
        ) : f.kind === 'date' && filled?.at ? (
          format.date(new Date(filled.at))
        ) : null;
      if (shown === null && waiting.has(f.role)) {
        if (waitsAt.get(f.role) !== f.id) {
          return <span title={label} aria-label={label} className="mx-0.5 inline-block h-5 min-w-16 rounded-sm border border-border bg-surface-subtle align-baseline" data-testid="other-field" />;
        }
        return (
          <span title={label} className="mx-0.5 inline-flex items-center gap-1 rounded-sm border border-border bg-surface-subtle px-1.5 py-0.5 align-baseline text-small text-text-secondary" data-testid="other-field" data-waiting="true">
            <Icon icon={Clock} size="sm" />
            {t('money.signing.waitingForRole', { role: f.role })}
          </span>
        );
      }
      return (
        <span className="mx-0.5 inline-flex items-center gap-1 rounded-sm border border-dashed border-border-strong px-1.5 py-0.5 align-baseline text-small text-text-muted" data-testid="other-field">
          {shown ?? `${label} · ${f.role}`}
        </span>
      );
    }
    const colour = roleColour(roles, f.role);
    const need = missing(f, values, signature, initials);
    const here = current === f.id;
    const ring = cn(need && 'ring-1 ring-current', here && 'ring-2 ring-current ring-offset-2 ring-offset-surface');
    const box = cn('mx-0.5 inline-flex scroll-mt-40 scroll-mb-24 items-center gap-1.5 rounded-sm px-2 align-baseline outline-none focus-visible:ring-2 focus-visible:ring-focus', colour, ring);
    const star = asked(f) && need ? <span aria-hidden>*</span> : null;
    switch (f.kind) {
      case 'signature':
      case 'initials': {
        const m = f.kind === 'signature' ? signature : (initials ?? (signature?.kind === 'typed' ? { kind: 'typed' as const, value: initialsOf(signature.value) } : null));
        return (
          <button
            type="button"
            aria-label={nameOf(f)}
            data-field-id={f.id}
            data-testid={`fill-${f.kind}`}
            data-current={here ? 'true' : undefined}
            className={cn(box, f.kind === 'signature' ? 'min-h-14 min-w-48 py-1' : 'min-h-11 min-w-20 py-1')}
            onFocus={() => setCurrent(f.id)}
            onClick={() => {
              setCurrent(f.id);
              setAdopting(f.kind === 'signature' || signature === null ? 'signature' : 'initials');
            }}
          >
            {mark(m, f.kind === 'initials') ?? (
              <>
                <Icon icon={PenLine} size="sm" />
                {t(f.kind === 'signature' ? 'money.signing.signHere' : 'money.signing.initialHere')}
                {star}
              </>
            )}
          </button>
        );
      }
      case 'date':
        return (
          <span data-field-id={f.id} tabIndex={-1} className={cn(box, 'py-0.5')} data-testid="fill-date">
            {today}
          </span>
        );
      case 'checkbox':
        return (
          <label data-field-id={f.id} data-current={here ? 'true' : undefined} className={cn(box, 'min-h-11 cursor-pointer py-1 md:min-h-9 md:pointer-coarse:min-h-control')} data-testid="fill-checkbox">
            <input
              type="checkbox"
              aria-label={nameOf(f)}
              aria-required={asked(f) || undefined}
              className="size-5 accent-accent"
              checked={values[f.id] === true}
              onFocus={() => setCurrent(f.id)}
              onKeyDown={onEnter(f)}
              onChange={(e) => onFill({ values: { ...values, [f.id]: e.target.checked } })}
            />
            <span>{label}</span>
            {star}
          </label>
        );
      case 'dropdown':
        return (
          <span className="mx-0.5 inline-flex items-center gap-1 align-baseline">
            <Select value={typeof values[f.id] === 'string' ? String(values[f.id]) : ''} onValueChange={(v) => onFill({ values: { ...values, [f.id]: v } })}>
              <SelectTrigger
                data-field-id={f.id}
                data-current={here ? 'true' : undefined}
                className={cn('h-11 min-w-40 scroll-mt-40 scroll-mb-24 md:h-9 md:pointer-coarse:h-control', colour, ring)}
                aria-label={nameOf(f)}
                aria-required={asked(f) || undefined}
                onFocus={() => setCurrent(f.id)}
                data-testid="fill-dropdown"
              >
                <SelectValue placeholder={label} />
              </SelectTrigger>
              <SelectContent>
                {f.options.map((o) => (
                  <SelectItem key={o} value={o}>
                    {o}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {star}
          </span>
        );
      default:
        return (
          <span className="mx-0.5 inline-flex items-center gap-1 align-baseline">
            <Input
              data-field-id={f.id}
              data-current={here ? 'true' : undefined}
              aria-label={nameOf(f)}
              aria-required={asked(f) || undefined}
              placeholder={label}
              maxLength={2000}
              enterKeyHint="next"
              className={cn('h-11 min-w-48 scroll-mt-40 scroll-mb-24 md:h-9 md:pointer-coarse:h-control', colour, ring)}
              value={String(values[f.id] ?? '')}
              onFocus={() => setCurrent(f.id)}
              onKeyDown={onEnter(f)}
              onChange={(e) => onFill({ values: { ...values, [f.id]: e.target.value } })}
              data-testid="fill-text"
            />
            {star}
          </span>
        );
    }
  };

  const priced = page.priced && choosing ? withChosen(page.priced, chosen) : page.priced;
  const pickLine = choosing ? (line: PricedLine, on: boolean) => onFill({ chosen: [...pick(offered, chosen, line, on)] }) : null;
  const lines = page.priced ? <PricedLines priced={page.priced} chosen={chosen} onPick={pickLine} /> : null;
  const totals = priced && priced.lines.some((l) => !l.optional) ? <PricedTotals totals={priced.totals} /> : null;
  const tableless = useMemo(() => !JSON.stringify(page.content ?? null).includes('"lineItems"'), [page.content]);

  const step =
    todo.length > 0 || mustPick || (choosing && !started) ? (
      <Button ref={primary} variant="primary" className="min-h-11 shrink-0 md:min-h-0" onClick={goNext} data-testid="signing-next">
        {started ? t('money.signing.next') : t('money.signing.start')}
        <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
      </Button>
    ) : bareSign && signature === null ? (
      <Button ref={primary} variant="primary" className="min-h-11 shrink-0 md:min-h-0" onClick={() => setAdopting('signature')} data-testid="signing-next">
        <Icon icon={PenLine} size="sm" />
        {t(approver ? 'money.documentSign.approve' : 'money.documentSign.sign')}
      </Button>
    ) : (
      <Button ref={primary} variant="primary" className="min-h-11 shrink-0 md:min-h-0" onClick={() => setFinishing(true)} disabled={busy} data-testid="signing-finish">
        <Icon icon={Check} size="sm" />
        {t('money.signing.finish')}
      </Button>
    );
  const percent = total === 0 ? 100 : Math.round((done / total) * 100);
  const progressText = done === total ? t(approver ? 'money.signing.allDoneApprove' : 'money.signing.allDone') : t('money.signing.progress', { done, count: total });

  const reviewRow = (f: Fillable) => {
    const has = holds(f, values, signature, initials);
    const shown =
      f.kind === 'signature'
        ? mark(signature, true)
        : f.kind === 'initials'
          ? mark(initials ?? (signature?.kind === 'typed' ? { kind: 'typed', value: initialsOf(signature.value) } : null), true)
          : f.kind === 'date'
            ? today
            : f.kind === 'checkbox'
              ? t(has ? 'money.signing.ticked' : 'money.signing.notTicked')
              : has
                ? <bdi>{String(values[f.id])}</bdi>
                : null;
    return (
      <li key={f.id} className="flex min-h-11 items-center gap-2 px-3 py-2" data-testid="review-row" data-filled={has ? 'true' : 'false'}>
        <Icon icon={has ? Check : Minus} size="sm" className={has ? 'text-success' : 'text-text-muted'} />
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="text-small text-text-secondary">{labelOf(f)}</span>
          <span className="truncate text-body text-text">{shown ?? t('money.signing.leftBlank')}</span>
        </span>
        {has ? null : (
          <Button
            variant="ghost"
            size="sm"
            className="min-h-11 md:min-h-0"
            onClick={() => {
              focusAfterReview.current = f.id;
              flushSync(() => setFinishing(false));
              go(f);
            }}
          >
            {t('money.signing.fillIn')}
          </Button>
        )}
      </li>
    );
  };

  const flow = canSign;
  const logo = page.theme.logoUrl ?? page.businessLogoUrl;
  return (
    <div className="flex min-h-screen flex-col">
      <header className="glass sticky top-0 z-20 border-b border-border" data-testid="signing-header">
        <div className="mx-auto flex max-w-4xl flex-col gap-2 px-4 py-3 md:px-6">
          <div className="flex items-center gap-2">
            {logo && logo !== brokenLogo ? <img src={logo} alt="" className="max-h-10 max-w-24 shrink-0 object-contain" onError={() => setBrokenLogo(logo)} data-testid="signing-logo" /> : null}
            <div className="flex min-w-0 flex-1 flex-col">
              <span className="truncate text-small text-text-secondary">{t('money.signing.from', { business: page.business })}</span>
              <h1 className="line-clamp-2 text-title-md text-text md:truncate">{page.document.title}</h1>
            </div>
            {flow ? (
              <Menu>
                <MenuTrigger asChild>
                  <Button variant="ghost" size="icon" className="min-h-11 min-w-11 shrink-0 md:min-h-0 md:min-w-0" aria-label={t('money.signing.more')} data-testid="signing-more">
                    <Icon icon={MoreHorizontal} size="sm" />
                  </Button>
                </MenuTrigger>
                <MenuContent>
                  {onDownload ? (
                    <MenuItem onSelect={onDownload} className="h-11 md:h-control" data-testid="document-pdf-download">
                      <Icon icon={Download} size="sm" />
                      {t('money.signing.downloadPdf')}
                    </MenuItem>
                  ) : null}
                  <MenuItem onSelect={onDecline} disabled={busy} className="h-11 md:h-control" data-testid="document-decline">
                    {t('money.documentSign.decline')}
                  </MenuItem>
                </MenuContent>
              </Menu>
            ) : onDownload ? (
              <Button variant="ghost" className="min-h-11 shrink-0 md:min-h-0" onClick={onDownload} data-testid="document-pdf-download">
                <Icon icon={Download} size="sm" />
                <span className="max-sm:sr-only">{t('money.signing.downloadPdf')}</span>
              </Button>
            ) : null}
            {flow ? step : null}
          </div>
          {flow ? (
            <div className="flex items-center gap-3" data-testid="signing-bar">
              <div
                role="progressbar"
                aria-label={t('money.signing.progressLabel')}
                aria-valuemin={0}
                aria-valuemax={total}
                aria-valuenow={done}
                aria-valuetext={progressText}
                className="h-progress flex-1 overflow-hidden rounded-2xs bg-chip"
              >
                <div className="h-full w-(--progress) bg-accent" style={{ '--progress': `${String(percent)}%` } as CSSProperties} />
              </div>
              <span className="shrink-0 text-small text-text-secondary tabular-nums" aria-live="polite" data-testid="signing-progress">
                {progressText}
              </span>
            </div>
          ) : null}
        </div>
      </header>
      <div className="mx-auto flex w-full max-w-4xl flex-col gap-4 px-3 py-4 md:px-6 md:py-8">
        {notices}
        <article ref={sheet} className="relative rounded-sm border border-border bg-surface px-5 py-8 shadow-card md:px-14 md:py-12" aria-label={page.document.title}>
          {flow && markerFor !== null && markerTop !== null ? (
            <div
              aria-hidden
              className="pointer-events-none absolute end-full top-(--marker) me-3 hidden h-8 -translate-y-1/2 items-center gap-1 rounded-sm bg-accent px-2 whitespace-nowrap text-small-medium text-accent-text shadow-card xl:flex"
              style={{ '--marker': `${String(markerTop)}px` } as CSSProperties}
              data-testid="signing-marker"
            >
              {t(current === null ? 'money.signing.start' : markerSays)}
              <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
            </div>
          ) : null}
          <ProseView doc={page.content} field={field} lines={lines} totals={totals} />
          {choosing && tableless ? (
            <>
              {lines}
              {totals}
            </>
          ) : null}
        </article>
      </div>
      <AdoptDialog
        key={adopting ?? 'closed'}
        open={adopting !== null}
        what={adopting ?? 'signature'}
        suggested={adopting === 'initials' ? initialsOf(signature?.kind === 'typed' ? signature.value : page.you.name) : page.you.name}
        onClose={() => {
          advanceAfterAdopt.current = false;
          setAdopting(null);
        }}
        onAdopt={(m) => {
          onFill(adopting === 'initials' ? { initials: m } : { signature: m });
          adopted.current = true;
          setAdopting(null);
        }}
        onCloseAutoFocus={(e) => {
          if (!movedAfterAdopt.current) return;
          movedAfterAdopt.current = false;
          e.preventDefault();
        }}
      />
      <Dialog open={finishing && canSign} onOpenChange={setFinishing}>
        <DialogContent
          title={t('money.signing.finishTitle')}
          closeLabel={t('shell.close')}
          className="sm:max-w-lg"
          data-testid="signing-finish-dialog"
          onCloseAutoFocus={(e) => {
            const id = focusAfterReview.current;
            focusAfterReview.current = null;
            const el = id === null ? null : elementOf(id);
            if (!el) return;
            e.preventDefault();
            el.focus({ preventScroll: true });
          }}
        >
          <div className="flex flex-col gap-4">
            {mine.length > 0 ? (
              <ul className="flex flex-col divide-y divide-border rounded-sm border border-border" data-testid="signing-review">
                {mine.map(reviewRow)}
              </ul>
            ) : signature ? (
              <div className="flex items-center gap-3 rounded-sm border border-border p-3">{mark(signature, false)}</div>
            ) : null}
            {choosing && priced ? (
              <ul className="flex flex-col divide-y divide-border rounded-sm border border-border text-body" data-testid="signing-chosen">
                {[...priced.lines.map((l) => ({ id: l.id, name: l.quantity === 1 ? l.name : `${l.quantity} × ${l.name}`, amount: l.amount })), { id: 'total', name: t('money.docEditor.total'), amount: priced.totals.total }].map((l) => (
                  <li key={l.id} className="flex justify-between gap-3 px-3 py-2 last:text-body-medium">
                    <bdi className="min-w-0">{l.name}</bdi>
                    <span className="shrink-0 tabular-nums">{format.micros(l.amount.amountMicros, l.amount.currency)}</span>
                  </li>
                ))}
              </ul>
            ) : null}
            {payment}
            <p className="text-small text-text-secondary">{t(approver ? 'money.documentSign.agreeApprove' : 'money.signing.consent')}</p>
            {error ? <Notice tone="danger" title={t('money.documentSign.refused')} description={error} /> : null}
            <div className="flex flex-wrap justify-end gap-2">
              <Button variant="ghost" className="min-h-11 md:min-h-0" onClick={() => setFinishing(false)} disabled={busy}>
                {t('records.cancel')}
              </Button>
              <Button
                variant="primary"
                className="min-h-11 md:min-h-0"
                disabled={busy || signature === null}
                onClick={onSign}
                data-testid="document-sign-submit"
              >
                {t(approver ? 'money.signing.agreeApprove' : 'money.signing.agreeSign')}
              </Button>
            </div>
          </div>
        </DialogContent>
      </Dialog>
    </div>
  );
}

const PIC_WIDTH = 600;
const PIC_HEIGHT = 180;

async function pictureToPng(file: File): Promise<string | null> {
  if (!/^image\/(png|jpeg|webp|gif)$/.test(file.type) || file.size > 5 * 1024 * 1024) return null;
  const url = URL.createObjectURL(file);
  try {
    const img = new window.Image();
    img.src = url;
    await img.decode();
    const scale = Math.min(PIC_WIDTH / img.naturalWidth, PIC_HEIGHT / img.naturalHeight, 1);
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(img.naturalWidth * scale));
    canvas.height = Math.max(1, Math.round(img.naturalHeight * scale));
    canvas.getContext('2d')?.drawImage(img, 0, 0, canvas.width, canvas.height);
    return canvas.toDataURL('image/png');
  } catch {
    return null;
  } finally {
    URL.revokeObjectURL(url);
  }
}

export function AdoptDialog({
  open,
  what,
  suggested,
  onClose,
  onAdopt,
  onCloseAutoFocus,
}: {
  open: boolean;
  what: 'signature' | 'initials';
  suggested: string;
  onClose: () => void;
  onAdopt: (m: Mark) => void;
  onCloseAutoFocus?: (e: Event) => void;
}) {
  const { t } = useApp();
  const [mode, setMode] = useState<'typed' | 'drawn' | 'upload'>('typed');
  const [typed, setTyped] = useState('');
  const [drawn, setDrawn] = useState<string | null>(null);
  const [picture, setPicture] = useState<string | null>(null);
  const [bad, setBad] = useState(false);
  const file = useRef<HTMLInputElement>(null);
  const value = mode === 'typed' ? (typed.trim() || suggested).trim() : mode === 'drawn' ? drawn : picture;
  const initials = what === 'initials';
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) onClose();
      }}
    >
      <DialogContent
        title={t(initials ? 'money.signing.adoptInitials' : 'money.signing.adoptSignature')}
        closeLabel={t('shell.close')}
        className="sm:max-w-xl"
        data-testid="adopt-dialog"
        {...(onCloseAutoFocus ? { onCloseAutoFocus } : {})}
      >
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (value) onAdopt(mode === 'typed' ? { kind: 'typed', value } : { kind: 'drawn', value });
          }}
        >
          <Tabs value={mode} onValueChange={(v) => setMode(v === 'drawn' ? 'drawn' : v === 'upload' ? 'upload' : 'typed')}>
            <TabsList aria-label={t('money.documentSign.yourSignature')}>
              <TabsTrigger value="typed" className="min-h-11 min-w-11 justify-center md:min-h-0 md:min-w-0">
                {t('money.documentSign.type')}
              </TabsTrigger>
              <TabsTrigger value="drawn" className="min-h-11 min-w-11 justify-center md:min-h-0 md:min-w-0">
                {t('money.documentSign.draw')}
              </TabsTrigger>
              <TabsTrigger value="upload" className="min-h-11 min-w-11 justify-center md:min-h-0 md:min-w-0">
                {t('money.signing.upload')}
              </TabsTrigger>
            </TabsList>
          </Tabs>
          {mode === 'typed' ? (
            <div className="flex flex-col gap-2">
              <Label htmlFor="adopt-typed">{t(initials ? 'money.signing.yourInitials' : 'money.documentSign.typedLabel')}</Label>
              <Input id="adopt-typed" autoFocus value={typed} placeholder={suggested} maxLength={initials ? 6 : 200} autoComplete={initials ? 'off' : 'name'} className="h-11 md:h-control" onChange={(e) => setTyped(e.target.value)} data-testid="adopt-typed" />
              {value ? (
                <div className="flex min-h-16 items-center rounded-sm border border-border px-4">
                  <span className="font-signature font-regular text-title-xl" data-testid="adopt-preview">
                    {value}
                  </span>
                </div>
              ) : null}
            </div>
          ) : mode === 'drawn' ? (
            <SignaturePad label={t('money.documentSign.drawLabel')} clearLabel={t('money.documentSign.clear')} disabled={false} onChange={setDrawn} />
          ) : (
            <div className="flex flex-col gap-2">
              <input
                ref={file}
                type="file"
                accept="image/png,image/jpeg,image/webp,image/gif"
                className="sr-only"
                tabIndex={-1}
                aria-hidden
                onChange={(e) => {
                  const f = e.target.files?.[0];
                  if (!f) return;
                  void pictureToPng(f).then((png) => {
                    setBad(png === null);
                    setPicture(png);
                  });
                }}
                data-testid="adopt-upload"
              />
              <Button onClick={() => file.current?.click()} className="min-h-11 self-start md:min-h-0">
                <Icon icon={Upload} size="sm" />
                {t('money.signing.choosePicture')}
              </Button>
              {bad ? <Notice tone="danger" title={t('money.signing.badPicture')} /> : null}
              {picture ? <img src={picture} alt={t('money.signing.picturePreview')} className="h-20 w-auto self-start rounded-sm border border-border" /> : null}
            </div>
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" className="min-h-11 md:min-h-0" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" className="min-h-11 md:min-h-0" disabled={!value} data-testid="adopt-confirm">
              {t('money.signing.adopt')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function SignedNotice({ title, description, waiting, pdf, name, onDownload = null, busy = false, children }: { title: string; description?: ReactNode; waiting: readonly string[]; pdf: string | null; name: string; onDownload?: (() => void) | null; busy?: boolean; children?: ReactNode }) {
  const { t } = useApp();
  const download = pdf ? () => downloadPdf(pdf, name) : onDownload;
  return (
    <section className="flex flex-col gap-4 rounded-sm border border-border bg-surface p-5 shadow-card md:p-6" aria-labelledby="signed-title" data-testid="signed-notice">
      <div className="flex items-start gap-3">
        <Icon icon={CircleCheck} className="size-icon-lg shrink-0 text-success" />
        <div className="flex min-w-0 flex-col gap-1">
          <h2 id="signed-title" className="text-title-md text-text">
            {title}
          </h2>
          {description ? <p className="text-body text-text-secondary">{description}</p> : null}
        </div>
      </div>
      {waiting.length > 0 ? (
        <div className="flex flex-col gap-2 border-t border-border pt-4">
          <h3 className="text-body-medium text-text">{t('money.signing.waitingFor')}</h3>
          <ul className="flex flex-col gap-1.5" data-testid="signed-waiting">
            {waiting.map((role) => (
              <li key={role} className="text-body text-text">
                <span>{role}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {children}
      {download ? (
        <Button variant="primary" className="min-h-11 self-start md:min-h-0" disabled={busy} onClick={download} data-testid="download-pdf">
          <Icon icon={Download} size="sm" />
          {t('money.signing.download')}
        </Button>
      ) : null}
    </section>
  );
}

export function DeclineForm({ busy, error, onCancel, onDecline }: { busy: boolean; error: string | null; onCancel: () => void; onDecline: (reason: string) => void }) {
  const { t } = useApp();
  const [reason, setReason] = useState('');
  return (
    <form
      className="flex flex-col gap-3 rounded-sm border border-border bg-surface p-4"
      onSubmit={(e) => {
        e.preventDefault();
        if (reason.trim()) onDecline(reason.trim());
      }}
    >
      <Label htmlFor="document-reason">{t('money.documentSign.reason')}</Label>
      <Textarea id="document-reason" autoFocus value={reason} maxLength={2000} required onChange={(e) => setReason(e.target.value)} disabled={busy} />
      {error ? <Notice tone="danger" title={t('money.documentSign.refused')} description={error} /> : null}
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="ghost" className="min-h-11 md:min-h-0" onClick={onCancel} disabled={busy}>
          {t('records.cancel')}
        </Button>
        <Button variant="danger" type="submit" className="min-h-11 md:min-h-0" disabled={busy || !reason.trim()} data-testid="document-decline-confirm">
          {t('money.documentSign.declineConfirm')}
        </Button>
      </div>
    </form>
  );
}

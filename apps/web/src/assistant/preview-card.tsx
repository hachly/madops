// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Badge, Button, Input, Label, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { Link, useRouterState } from '@tanstack/react-router';
import { useId, useState } from 'react';
import { DateTimeInput } from '../shared/date-input.tsx';
import { useApi } from '../api/api-context.tsx';
import { errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { ActionDetails, type ActionDetail } from '../shared/action-details.tsx';
import { saysAmount } from '../shared/actions.ts';
import { recordPage } from '../shared/record-path.ts';
import type { PreviewCard } from './types.ts';

type Edit = NonNullable<ActionDetail['edit']>;

const INPUT_TYPES: Readonly<Partial<Record<Edit['kind'], string>>> = { number: 'number', money: 'number', date: 'date' };

function rawAt(input: unknown, path: readonly string[]): unknown {
  return path.reduce<unknown>((at, key) => (typeof at === 'object' && at !== null ? (at as Record<string, unknown>)[key] : undefined), input);
}

function typedOf(edit: Edit, raw: unknown): string {
  if (edit.kind === 'list' && Array.isArray(raw)) return raw.join('\n');
  if (edit.kind === 'money' && typeof raw === 'object' && raw !== null) {
    const { amount, amountMicros } = raw as { amount?: unknown; amountMicros?: unknown };
    return String(amountMicros === undefined ? amount : Number(amountMicros) / 1_000_000);
  }
  return typeof raw === 'string' ? raw : typeof raw === 'number' || typeof raw === 'boolean' ? String(raw) : '';
}

function valueOf(edit: Edit, typed: string, raw: unknown): unknown {
  switch (edit.kind) {
    case 'number':
      return typed.trim() === '' ? null : Number(typed);
    case 'yes-no':
      return typed === 'true';
    case 'list':
      return typed
        .split('\n')
        .map((line) => line.trim())
        .filter(Boolean);
    case 'money': {
      const money = raw as Record<string, unknown>;
      return 'amountMicros' in money ? { ...money, amountMicros: Math.round(Number(typed) * 1_000_000) } : { ...money, amount: Number(typed) };
    }
    default:
      return typed;
  }
}

function EditField({ id, label, edit, value, onChange }: { id: string; label: string; edit: Edit; value: string; onChange: (value: string) => void }) {
  const { t, prefs } = useApp();
  const options = edit.kind === 'yes-no' ? [{ value: 'true', label: t('assistant.card.yes') }, { value: 'false', label: t('assistant.card.no') }] : edit.options;
  const type = INPUT_TYPES[edit.kind];
  return (
    <div className="flex flex-col gap-1">
      <Label htmlFor={id}>{label}</Label>
      {options ? (
        <Select value={value} onValueChange={onChange}>
          <SelectTrigger id={id}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {options.map((option) => (
              <SelectItem key={option.value} value={option.value}>
                {option.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : edit.kind === 'long-text' || edit.kind === 'list' ? (
        <Textarea id={id} rows={4} value={value} onChange={(e) => onChange(e.target.value)} />
      ) : edit.kind === 'time' ? (
        <DateTimeInput id={id} zone={prefs.timeZone} value={value || null} onChange={(at) => onChange(at ?? '')} />
      ) : (
        <Input id={id} value={value} onChange={(e) => onChange(e.target.value)} {...(type ? { type } : {})} {...(type === 'number' ? { step: 'any' } : {})} />
      )}
    </div>
  );
}

export function PreviewCardView({ card, onChange }: { card: PreviewCard; onChange: (card: PreviewCard) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [editing, setEditing] = useState<Record<string, string> | null>(null);
  const formId = useId();
  const summary = card.words?.summary ?? card.summary;
  const details = card.words?.details ?? [];
  const cost = card.cost && card.cost.amountMicros > 0 ? format.micros(card.cost.amountMicros, card.cost.currency) : null;
  const unpriced = card.tool === 'payments.refunds.create' || (card.cost === null && ['enrol', 'review-request'].includes(String(rawAt(card.input, ['action', 'type']))));
  const fields = details.flatMap(({ label, edit }) => (edit ? [{ label, edit, key: edit.path.join('.'), raw: rawAt(card.input, edit.path) }] : []));
  const typed = (f: (typeof fields)[number]) => typedOf(f.edit, f.raw);

  const act = async (run: () => Promise<PreviewCard>) => {
    setBusy(true);
    setProblem(null);
    try {
      onChange(await run());
    } catch (caught) {
      setProblem(errorOf(caught).message);
    } finally {
      setBusy(false);
    }
  };

  const create = () =>
    act(async () => {
      const answer = await api.call('assistant.previews.confirm', { id: card.id });
      return answer.card;
    });
  const dismiss = () => act(() => api.call('assistant.previews.dismiss', { id: card.id }));
  const save = (values: Record<string, string>) =>
    act(async () => {
      const changes: Record<string, unknown> = {};
      for (const f of fields) {
        const given = values[f.key];
        const [outer, inner] = f.edit.path;
        if (given === undefined || given === typed(f) || outer === undefined) continue;
        const next = valueOf(f.edit, given, f.raw);
        changes[outer] = inner === undefined ? next : { ...((changes[outer] ?? rawAt(card.input, [outer])) as Record<string, unknown>), [inner]: next };
      }
      const edited = Object.keys(changes).length ? await api.call('assistant.previews.edit', { id: card.id, changes }) : card;
      setEditing(null);
      return edited;
    });

  const open = card.status === 'open';
  const page = recordPage(useRouterState({ select: (state) => state.location.pathname }), card);
  return (
    <section
      className="flex flex-col gap-2 rounded-md border border-accent-border bg-surface p-3"
      aria-label={t('assistant.card.label')}
      data-testid="preview-card"
      data-card-id={card.id}
      data-status={card.status}
    >
      <div className="flex items-start justify-between gap-2">
        <div className="flex min-w-0 flex-col gap-0.5 wrap-anywhere">
          <p className="text-body-medium text-text" data-testid="preview-card-summary">
            {summary}
          </p>
          {open && card.words && card.reason ? <p className="text-small text-text-muted">{card.reason}</p> : null}
          {open && card.words?.note ? (
            <p className="text-small text-warning" data-testid="preview-card-note">
              {card.words.note}
            </p>
          ) : null}
        </div>
        {open ? null : <Badge tone={card.status === 'confirmed' ? 'success' : 'neutral'}>{t(card.status === 'confirmed' ? 'assistant.card.created' : 'assistant.card.dismissed')}</Badge>}
      </div>
      <dl className="grid grid-cols-1 gap-x-3 gap-y-1 text-small sm:grid-cols-4">
        {card.recipients.length ? (
          <>
            <dt className="text-text-muted">{t('assistant.card.recipients')}</dt>
            <dd className="text-text sm:col-span-3" data-testid="preview-card-recipients">
              {format.list(card.recipients.slice(0, 3).map((r) => (r.name && r.name !== r.address ? `${r.name} (${displayPhone(r.address)})` : displayPhone(r.address))))}
              {card.recipients.length > 3 ? ` ${t('assistant.card.more', { count: card.recipients.length - 3 })}` : ''}
            </dd>
          </>
        ) : null}
        <ActionDetails details={details.filter((d) => !(editing && d.edit) && !summary.includes(`“${d.value}”`))} />
        {(cost !== null && saysAmount(summary, cost)) || unpriced ? null : (
          <>
            <dt className="text-text-muted">{t('assistant.card.cost')}</dt>
            <dd className="text-text sm:col-span-3" data-testid="preview-card-cost">
              {card.cost ? (
                <>
                  {cost !== null ? <Mono>{cost}</Mono> : null} <span className="text-text-muted">{card.cost.description}</span>
                </>
              ) : (
                t('assistant.card.free')
              )}
            </dd>
          </>
        )}
      </dl>
      {editing ? (
        <form
          id={formId}
          className="flex flex-col gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            void save(editing);
          }}
        >
          {fields.map((f) => (
            <EditField key={f.key} id={`${formId}-${f.key}`} label={f.edit.unit ? t('assistant.card.inUnit', { label: f.label, unit: f.edit.unit }) : f.label} edit={f.edit} value={editing[f.key] ?? ''} onChange={(value) => setEditing({ ...editing, [f.key]: value })} />
          ))}
          <div className="flex justify-end gap-2">
            <Button size="sm" variant="ghost" onClick={() => setEditing(null)}>
              {t('assistant.card.cancelEdit')}
            </Button>
            <Button size="sm" variant="primary" type="submit" disabled={busy} data-testid="preview-card-save">
              {t('assistant.card.saveEdit')}
            </Button>
          </div>
        </form>
      ) : open ? (
        <div className="flex flex-wrap justify-end gap-2">
          <Button size="sm" variant="ghost" disabled={busy} onClick={() => void dismiss()} data-testid="preview-card-dismiss">
            {t('assistant.card.notNow')}
          </Button>
          {fields.length ? (
            <Button size="sm" variant="secondary" disabled={busy} onClick={() => setEditing(Object.fromEntries(fields.map((f) => [f.key, typed(f)])))} data-testid="preview-card-edit">
              {t('assistant.card.edit')}
            </Button>
          ) : null}
          <Button size="sm" variant="primary" disabled={busy} onClick={() => void create()} data-testid="preview-card-create">
            {card.words?.button ?? t('assistant.card.create')}
          </Button>
        </div>
      ) : page ? (
        <Button size="sm" variant="secondary" asChild className="self-end">
          <Link to={page} data-testid="preview-card-open">
            {t('assistant.card.open')}
          </Link>
        </Button>
      ) : null}
      {problem ? (
        <p className="text-small text-danger" role="alert">
          {problem}
        </p>
      ) : null}
    </section>
  );
}

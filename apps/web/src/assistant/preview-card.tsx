// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Input, Label, Mono } from '@mados/ui';
import { useId, useState } from 'react';
import { useApi } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import type { PreviewCard } from './types.ts';

type Value = string | number | boolean | string[];
interface Field {
  path: [string] | [string, string];
  value: Value;
}

const isValue = (v: unknown): v is Value => typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean' || (Array.isArray(v) && v.every((x) => typeof x === 'string'));

export function fieldsOf(input: unknown): Field[] {
  if (typeof input !== 'object' || input === null) return [];
  const out: Field[] = [];
  for (const [key, value] of Object.entries(input as Record<string, unknown>)) {
    if (HIDDEN.has(key) || key.endsWith('Id')) continue;
    if (isValue(value)) out.push({ path: [key], value });
    else if (typeof value === 'object' && value !== null && !Array.isArray(value)) {
      for (const [inner, v] of Object.entries(value as Record<string, unknown>)) if (isValue(v) && !HIDDEN.has(inner) && !inner.endsWith('Id')) out.push({ path: [key, inner], value: v });
    }
  }
  return out;
}

const KINDS: Readonly<Record<string, string>> = { contact: 'contacts', company: 'companies', opportunity: 'opportunities', task: 'tasks' };

function kindOf(tool: string, input: unknown): MessageKey {
  const kind = typeof input === 'object' && input !== null ? (input as Record<string, unknown>)['kind'] : undefined;
  const head = (typeof kind === 'string' ? KINDS[kind] : undefined) ?? tool.split('.')[0] ?? '';
  return (Object.values(KINDS).includes(head) ? `assistant.card.records.${head}` : 'assistant.card.records.other') as MessageKey;
}

const HIDDEN = new Set(['ids', 'recordIds', 'kind', 'type', 'operationId']);

const show = (value: Value) => (Array.isArray(value) ? value.join(', ') : String(value));

export function PreviewCardView({ card, onChange }: { card: PreviewCard; onChange: (card: PreviewCard) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [editing, setEditing] = useState<Record<string, string> | null>(null);
  const formId = useId();
  const fields = fieldsOf(card.input);
  const key = (f: Field) => f.path.join('.');

  const act = async (run: () => Promise<PreviewCard>) => {
    setBusy(true);
    setProblem(null);
    try {
      onChange(await run());
    } catch (caught) {
      setProblem(caught instanceof ToolCallError ? caught.message : String(caught));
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
        const typed = values[key(f)];
        if (typed === undefined || typed === show(f.value)) continue;
        const next: Value = Array.isArray(f.value) ? typed.split(',').map((s) => s.trim()).filter(Boolean) : typeof f.value === 'number' ? Number(typed) : typeof f.value === 'boolean' ? typed === 'true' : typed;
        if (f.path.length === 1) changes[f.path[0]] = next;
        else {
          const [outer, inner] = f.path;
          const base = (changes[outer] as Record<string, unknown> | undefined) ?? { ...((card.input as Record<string, Record<string, unknown>>)[outer] ?? {}) };
          changes[outer] = { ...base, [inner]: next };
        }
      }
      const edited = Object.keys(changes).length ? await api.call('assistant.previews.edit', { id: card.id, changes }) : card;
      setEditing(null);
      return edited;
    });

  const open = card.status === 'open';
  return (
    <section
      className="flex flex-col gap-2 rounded-md border border-accent-border bg-surface p-3"
      aria-label={t('assistant.card.label')}
      data-testid="preview-card"
      data-card-id={card.id}
      data-status={card.status}
    >
      <div className="flex items-start justify-between gap-2">
        <p className="text-body-medium text-text" data-testid="preview-card-summary">
          {card.summary}
        </p>
        {open ? null : <Badge tone={card.status === 'confirmed' ? 'success' : 'neutral'}>{t(card.status === 'confirmed' ? 'assistant.card.created' : 'assistant.card.dismissed')}</Badge>}
      </div>
      <dl className="grid grid-cols-3 gap-x-3 gap-y-1 text-small">
        {card.recordIds.length ? (
          <>
            <dt className="text-text-muted">{t('assistant.card.affects')}</dt>
            <dd className="col-span-2 text-text" data-testid="preview-card-records">
              <Mono>{format.number(card.recordIds.length)}</Mono> {t(kindOf(card.tool, card.input))}
            </dd>
          </>
        ) : null}
        {card.recipients.length ? (
          <>
            <dt className="text-text-muted">{t('assistant.card.recipients')}</dt>
            <dd className="col-span-2 text-text" data-testid="preview-card-recipients">
              {card.recipients
                .slice(0, 3)
                .map((r) => r.name || r.address)
                .join(', ')}
              {card.recipients.length > 3 ? ` ${t('assistant.card.more', { count: card.recipients.length - 3 })}` : ''}
            </dd>
          </>
        ) : null}
        {fields.map((f) => (
          <div key={key(f)} className="contents">
            <dt className="truncate text-text-muted">{f.path[f.path.length - 1]}</dt>
            <dd className="col-span-2 break-words text-text" data-testid={`preview-card-value-${key(f)}`}>
              {show(f.value)}
            </dd>
          </div>
        ))}
        <dt className="text-text-muted">{t('assistant.card.cost')}</dt>
        <dd className="col-span-2 text-text" data-testid="preview-card-cost">
          {card.cost ? (
            <>
              <Mono>{format.micros(card.cost.amountMicros, card.cost.currency)}</Mono> <span className="text-text-muted">{card.cost.description}</span>
            </>
          ) : (
            t('assistant.card.free')
          )}
        </dd>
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
            <div key={key(f)} className="flex flex-col gap-1">
              <Label htmlFor={`${formId}-${key(f)}`}>{f.path[f.path.length - 1]}</Label>
              <Input id={`${formId}-${key(f)}`} value={editing[key(f)] ?? ''} onChange={(e) => setEditing({ ...editing, [key(f)]: e.target.value })} />
            </div>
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
            <Button size="sm" variant="secondary" disabled={busy} onClick={() => setEditing(Object.fromEntries(fields.map((f) => [key(f), show(f.value)])))} data-testid="preview-card-edit">
              {t('assistant.card.edit')}
            </Button>
          ) : null}
          <Button size="sm" variant="primary" disabled={busy} onClick={() => void create()} data-testid="preview-card-create">
            {t('assistant.card.create')}
          </Button>
        </div>
      ) : null}
      {problem ? (
        <p className="text-small text-danger" role="alert">
          {problem}
        </p>
      ) : null}
    </section>
  );
}

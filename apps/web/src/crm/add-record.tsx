// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, FieldRow, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { Link, useNavigate, useRouter } from '@tanstack/react-router';
import { useEffect, useMemo, useState } from 'react';
import { useApi, useNamedToolQuery, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { kindWord } from '../records/kinds.ts';
import { useNamedChange } from '../records/page/side-cards.tsx';
import type { RecordKindConfig, RecordRow } from '../records/types.ts';
import { choiceText } from '../records/values.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';
import { PersonPicker } from '../shared/people.tsx';
import { TagsPicker } from '../shared/tag-picker.tsx';

interface Question {
  path: string;
  key: string;
  label: string;
  type: string;
  custom: boolean;
  required: boolean;
  options: { value: string; label: string }[];
}

const ASKABLE = new Set(['text', 'long-text', 'number', 'date', 'checkbox', 'single-choice', 'phone', 'email', 'link']);
const STANDARD = new Set(['text', 'long-text', 'email', 'phone', 'date', 'choice']);

function toValue(question: Question, raw: string | boolean): unknown {
  if (question.type === 'checkbox') return raw === true;
  if (question.type === 'number') return Number(raw);
  return typeof raw === 'string' ? raw.trim() : raw;
}

function LookAlikes({ kind, subAccountId, values, onOpen, onPick }: { kind: RecordKindConfig; subAccountId: string; values: Record<string, string | boolean>; onOpen: () => void; onPick: AddRecordDialogProps['onPick'] }) {
  const { t } = useApp();
  const text = (key: string) => (typeof values[key] === 'string' ? values[key].trim() : '');
  const conditions = [
    ...(text('name').length >= 3 ? [{ field: 'name', op: 'contains', value: text('name') }] : []),
    ...(['domain', 'email', 'phone'] as const).filter((key) => kind.standardFields.some((f) => f.key === key) && text(key).length >= 5).map((key) => ({ field: key, op: 'is', value: text(key) })),
  ];
  const probe = JSON.stringify(conditions);
  const [asked, setAsked] = useState(probe);
  useEffect(() => {
    const timer = window.setTimeout(() => setAsked(probe), 350);
    return () => window.clearTimeout(timer);
  }, [probe]);
  const parsed = JSON.parse(asked) as unknown[];
  const found = useNamedToolQuery<Record<string, unknown>>(kind.tools.list, parsed.length ? { ...kind.scope, limit: 3, filter: { any: parsed } } : null);
  const list = found.data?.[kind.rowsKey];
  const rows = Array.isArray(list) ? (list as RecordRow[]) : [];
  if (!parsed.length || rows.length === 0) return null;
  return (
    <Notice
      tone="info"
      title={t('crm.add.lookAlikes', { records: kindWord(t, kind, 'many') })}
      description={
        <span className="flex flex-wrap gap-x-3 gap-y-1" data-testid="add-look-alikes">
          {rows.map((row) => onPick ? (
            <button key={row.id} type="button" className="text-text-accent hover:underline" onClick={() => { onOpen(); onPick(row); }}>
              {kind.name(row) || t('records.unnamed')}
            </button>
          ) : (
            <Link key={row.id} to={kind.route} params={{ subAccountId, recordId: row.id }} className="text-text-accent hover:underline" onClick={onOpen}>
              {kind.name(row) || t('records.unnamed')}
            </Link>
          ))}
        </span>
      }
    />
  );
}

export interface AddRecordDialogProps {
  kind: RecordKindConfig;
  subAccountId: string;
  open: boolean;
  onClose: () => void;
  onPick?: (row: RecordRow) => void;
  onUndo?: (id: string) => void;
  allCustom?: boolean;
}

export function AddRecordDialog({ kind, subAccountId, open, onClose, onPick, onUndo, allCustom = false }: AddRecordDialogProps) {
  const { t } = useApp();
  const api = useApi();
  const change = useNamedChange();
  const navigate = useNavigate();
  const router = useRouter();
  const fieldsQuery = useToolQuery('custom-fields.list', open ? { kind: kind.kind } : null);
  const [values, setValues] = useState<Record<string, string | boolean>>({});
  const [ownerId, setOwnerId] = useState<string | null>(null);
  const [tags, setTags] = useState<string[]>([]);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [general, setGeneral] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [round, setRound] = useState(0);

  useEffect(() => {
    if (!open) return;
    setValues({});
    setOwnerId(null);
    setTags([]);
    setErrors({});
    setGeneral(null);
  }, [open]);

  const questions = useMemo<Question[]>(() => {
    const standard = kind.standardFields
      .filter((f) => f.editable && STANDARD.has(f.type))
      .map((f) => ({
        path: f.key,
        key: f.key,
        label: t(f.label),
        type: f.type,
        custom: false,
        required: kind.identifiedBy === undefined && kind.searchFields[0] === f.key,
        options: (f.options ?? []).map((o) => ({ value: o.value, label: choiceText(t, o.label) })),
      }));
    const custom = (fieldsQuery.data?.fields ?? [])
      .filter((f) => ASKABLE.has(f.type) && (allCustom || f.required))
      .map((f) => ({ path: `fields.${f.key}`, key: f.key, label: f.name, type: f.type, custom: true, required: f.required, options: f.options.map((o) => ({ value: o, label: o })) }));
    return [...standard, ...custom];
  }, [kind, fieldsQuery.data, allCustom, t]);

  const filled = (path: string) => String(values[path] ?? '').trim() !== '';
  const missing = questions.some((q) => q.required && q.type !== 'checkbox' && !filled(q.path)) || (kind.identifiedBy !== undefined && !kind.identifiedBy.some(filled));

  const save = async (another = false) => {
    const input: Record<string, unknown> = { ...kind.scope };
    const fields: Record<string, unknown> = {};
    for (const q of questions) {
      const raw = values[q.path];
      if (raw === undefined || raw === '') continue;
      if (q.custom) fields[q.key] = toValue(q, raw);
      else input[q.key] = toValue(q, raw);
    }
    if (Object.keys(fields).length || allCustom) input['fields'] = fields;
    if (ownerId) input['ownerId'] = ownerId;
    if (tags.length) input['tags'] = tags;
    if (!kind.tools.create) return;
    setBusy(true);
    setErrors({});
    setGeneral(null);
    let made: string | null = null;
    const added = await change<RecordRow>({
      tool: kind.tools.create,
      input,
      done: t('crm.add.added', { record: kindWord(t, kind, 'one') }),
      after: (result) => {
        if (result === null && made !== null) {
          onUndo?.(made);
          if (!onPick && router.state.location.pathname.endsWith(`/${made}`)) router.history.back();
        }
        api.cache.invalidate(kind.tools.list);
      },
      onError: (error: ToolCallError) => {
        const named = error.fieldMessages();
        if (Object.keys(named).length) setErrors(named);
        else setGeneral(error.message);
        return true;
      },
    });
    setBusy(false);
    if (added) {
      made = added.id;
      if (another) {
        setValues({});
        setOwnerId(null);
        setTags([]);
        setRound((n) => n + 1);
        return;
      }
      onClose();
      if (onPick) onPick(added);
      else void navigate({ to: kind.route, params: { subAccountId, recordId: added.id } });
    }
  };

  const one = kindWord(t, kind, 'one');
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('crm.add.title', { record: one })} closeLabel={t('shell.close')} data-testid="add-record-dialog">
        <form
          className="flex flex-col gap-4"
          data-testid="add-record"
          onSubmit={(e) => {
            e.preventDefault();
            if (!missing && !busy) void save();
          }}
        >
          {general ? <Notice tone="danger" title={t('crm.add.refused')} description={general} /> : null}
          {kind.tools.duplicates ? <LookAlikes kind={kind} subAccountId={subAccountId} values={values} onOpen={onClose} onPick={onPick} /> : null}
          {questions.map((q, index) => {
            const id = `add-${q.key}`;
            const value = values[q.path];
            const set = (next: string | boolean) => setValues((v) => ({ ...v, [q.path]: next }));
            return (
              <FieldRow key={q.path} label={q.required ? t('crm.add.requiredLabel', { label: q.label }) : q.label} htmlFor={id} error={errors[q.path]}>
                {q.type === 'choice' || q.type === 'single-choice' ? (
                  <Select value={typeof value === 'string' ? value : ''} onValueChange={set}>
                    <SelectTrigger id={id} aria-label={q.label}>
                      <SelectValue placeholder={t('crm.add.choose')} />
                    </SelectTrigger>
                    <SelectContent>
                      {q.options.map((o) => (
                        <SelectItem key={o.value} value={o.value}>
                          {o.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                ) : q.type === 'checkbox' ? (
                  <span className="flex min-h-control items-center">
                    <Checkbox id={id} checked={value === true} onCheckedChange={(next) => set(next === true)} />
                  </span>
                ) : q.type === 'long-text' ? (
                  <Textarea id={id} value={typeof value === 'string' ? value : ''} onChange={(e) => set(e.target.value)} />
                ) : (
                  <Input
                    key={index === 0 ? round : undefined}
                    id={id}
                    autoFocus={index === 0}
                    type={q.type === 'email' ? 'email' : q.type === 'phone' ? 'tel' : q.type === 'date' ? 'date' : q.type === 'number' ? 'number' : 'text'}
                    value={typeof value === 'string' ? value : ''}
                    onChange={(e) => set(e.target.value)}
                    aria-invalid={errors[q.path] ? true : undefined}
                    data-testid={`add-${q.key}`}
                  />
                )}
              </FieldRow>
            );
          })}
          {kind.hasOwner === false ? null : (
            <FieldRow label={t('records.field.owner')} htmlFor="add-owner" error={errors['ownerId']}>
              <PersonPicker id="add-owner" label={t('records.field.owner')} value={ownerId} onChange={setOwnerId} clearable />
            </FieldRow>
          )}
          <FieldRow label={t('records.field.tags')} htmlFor="add-tags" error={errors['tags']}>
            <TagsPicker id="add-tags" value={tags} onChange={setTags} creatable text={{ label: t('records.field.tags') }} />
          </FieldRow>
          <CreateFooter
            onCancel={onClose}
            action={t('crm.add.save', { record: one })}
            disabled={missing}
            busy={busy}
            testId="add-record-save"
            secondary={onPick ? null : (
              <Button type="button" variant="secondary" disabled={busy || missing} onClick={() => void save(true)} data-testid="add-record-save-another">
                {t('crm.add.saveAnother')}
              </Button>
            )}
          />
        </form>
      </DialogContent>
    </Dialog>
  );
}

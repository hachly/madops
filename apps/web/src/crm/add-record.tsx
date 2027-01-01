// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Link, useNavigate, useRouter } from '@tanstack/react-router';
import { useEffect, useMemo, useState } from 'react';
import { useApi, useNamedToolQuery, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { kindWord } from '../records/kinds.ts';
import { askedFields, givenFields, lacks, NewField, useNewFiles } from '../records/new-fields.tsx';
import { useNamedChange } from '../records/page/side-cards.tsx';
import type { RecordKindConfig, RecordRow } from '../records/types.ts';
import { choiceText } from '../records/values.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';
import { PersonPicker } from '../shared/people.tsx';
import { TagsPicker } from '../shared/tag-picker.tsx';

const STANDARD = new Set(['text', 'email', 'phone', 'date', 'choice']);

function LookAlikes({ kind, subAccountId, values, onOpen, onPick }: { kind: RecordKindConfig; subAccountId: string; values: Record<string, string>; onOpen: () => void; onPick: AddRecordDialogProps['onPick'] }) {
  const { t } = useApp();
  const text = (key: string) => values[key]?.trim() ?? '';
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
  const uploadFiles = useNewFiles();
  const [values, setValues] = useState<Record<string, string>>({});
  const [typed, setTyped] = useState<Record<string, unknown>>({});
  const [ownerId, setOwnerId] = useState<string | null>(null);
  const [tags, setTags] = useState<string[]>([]);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [general, setGeneral] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [round, setRound] = useState(0);

  useEffect(() => {
    setValues({});
    setTyped({});
    setOwnerId(null);
    setTags([]);
    setErrors({});
    setGeneral(null);
  }, [open]);

  const standard = useMemo(() => kind.standardFields.filter((f) => f.editable && STANDARD.has(f.type)), [kind]);
  const asked = askedFields(fieldsQuery.data?.fields ?? [], typed, allCustom);
  const needed = (key: string) => kind.identifiedBy === undefined && kind.nameField === key;
  const labelled = (label: string, required: boolean) => (required ? t('crm.add.requiredLabel', { label }) : label);
  const filled = (key: string) => (values[key] ?? '').trim() !== '';
  const missing = standard.some((f) => needed(f.key) && !filled(f.key)) || asked.some((f) => lacks(f, typed)) || (kind.identifiedBy !== undefined && !kind.identifiedBy.some(filled));

  const save = async (another = false) => {
    const input: Record<string, unknown> = { ...kind.scope };
    for (const f of standard) if (filled(f.key)) input[f.key] = values[f.key]?.trim();
    const { fields, files } = givenFields(asked, typed);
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
        const said = error.under([...standard.map((f) => f.key), ...asked.map((f) => `fields.${f.key}`), 'ownerId', 'tags']);
        setErrors(said.errors);
        setGeneral(said.rest);
        return true;
      },
    });
    if (added) {
      await uploadFiles(added.id, files);
      if (files.length) api.cache.invalidate(kind.tools.get, kind.tools.list);
    }
    setBusy(false);
    if (added) {
      made = added.id;
      if (another) {
        setValues({});
        setTyped({});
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
          {standard.map((f, index) => {
            const id = `add-${f.key}`;
            const label = t(f.label);
            const set = (next: string) => setValues((v) => ({ ...v, [f.key]: next }));
            return (
              <FieldRow key={f.key} label={labelled(label, needed(f.key))} htmlFor={id} error={errors[f.key]}>
                {f.type === 'choice' ? (
                  <Select value={values[f.key] ?? ''} onValueChange={set}>
                    <SelectTrigger id={id} aria-label={label}>
                      <SelectValue placeholder={t('crm.add.choose')} />
                    </SelectTrigger>
                    <SelectContent>
                      {(f.options ?? []).map((o) => (
                        <SelectItem key={o.value} value={o.value}>
                          {choiceText(t, o.label)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                ) : (
                  <Input
                    key={index === 0 ? round : undefined}
                    id={id}
                    autoFocus={index === 0}
                    type={f.type === 'email' ? 'email' : f.type === 'phone' ? 'tel' : f.type === 'date' ? 'date' : 'text'}
                    value={values[f.key] ?? ''}
                    onChange={(e) => set(e.target.value)}
                    aria-invalid={errors[f.key] ? true : undefined}
                    data-testid={`add-${f.key}`}
                  />
                )}
              </FieldRow>
            );
          })}
          {asked.map((field, index) => (
            <NewField
              key={`${field.id} ${String(round)}`}
              field={field}
              typed={typed}
              id={`add-${field.key}`}
              label={labelled(field.name, field.required)}
              error={errors[`fields.${field.key}`]}
              autoFocus={index === 0 && standard.length === 0}
              onChange={(next) => setTyped((now) => ({ ...now, [field.key]: next }))}
            />
          ))}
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

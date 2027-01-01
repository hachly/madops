// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  Checkbox,
  Dialog,
  DialogContent,
  FieldRow,
  Icon,
  Input,
  Mono,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Switch,
  Textarea,
} from '@mados/ui';
import { ChevronDown, ChevronRight, ImagePlus, X } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { MediaPicker } from '../money/media-picker.tsx';
import type { CustomField, FieldFolder, FieldType, OptionImages } from '../records/types.ts';
import { OptionImage } from '../records/values.tsx';
import { ReadNotice, useSettingsChange } from './access.tsx';

export const FIELD_TYPES: readonly FieldType[] = [
  'text',
  'long-text',
  'number',
  'money',
  'date',
  'checkbox',
  'single-choice',
  'multiple-choice',
  'phone',
  'email',
  'link',
  'file',
  'calculated',
  'datetime',
  'users',
  'rich-text',
];

export const fieldTypeText = (type: FieldType) => `settings.fieldType.${type}` as MessageKey;

export const CHOICE: readonly FieldType[] = ['single-choice', 'multiple-choice'];
const NUMERIC: readonly FieldType[] = ['number', 'money', 'calculated'];
const FORMULA_OPS = ['sum', 'difference', 'days-between'] as const;
type FormulaOp = (typeof FORMULA_OPS)[number];
const CONDITION_OPS = ['is', 'not_empty', 'more_than'] as const;
type ConditionOp = (typeof CONDITION_OPS)[number];

function formulaInputs(fields: readonly CustomField[], op: FormulaOp, self: string | null): CustomField[] {
  return fields.filter((f) => f.id !== self && (op === 'days-between' ? f.type === 'date' : NUMERIC.includes(f.type)));
}

function conditionValue(on: CustomField | undefined, op: ConditionOp, text: string): unknown {
  if (op === 'not_empty') return undefined;
  if (on?.type === 'checkbox') return text !== 'false';
  if (op === 'more_than' || (on && NUMERIC.includes(on.type))) return text.trim() === '' ? undefined : Number(text);
  return text;
}

function DialogButtons({ busy, disabled, onCancel, submit }: { busy: boolean; disabled: boolean; onCancel: () => void; submit: string }) {
  const { t } = useApp();
  return (
    <div className="flex justify-end gap-2 pt-2">
      <Button variant="ghost" onClick={onCancel}>
        {t('records.cancel')}
      </Button>
      <Button variant="primary" type="submit" disabled={disabled || busy} data-testid="dialog-submit">
        {submit}
      </Button>
    </div>
  );
}

function Choice<V extends string>({ id, value, onChange, options, disabled, testId }: { id: string; value: V; onChange: (value: V) => void; options: { value: V; label: string }[]; disabled?: boolean; testId?: string }) {
  return (
    <Select value={value} onValueChange={(next) => onChange(next as V)} disabled={disabled ?? false}>
      <SelectTrigger id={id} data-testid={testId}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {options.map((o) => (
          <SelectItem key={o.value} value={o.value}>
            {o.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

export function optionsOf(text: string): string[] {
  return text
    .split('\n')
    .map((o) => o.trim())
    .filter(Boolean);
}

export function OptionsRow({ value, onChange, error }: { value: string; onChange: (value: string) => void; error: string | null }) {
  const { t } = useApp();
  return (
    <FieldRow label={t('settings.fields.options')} htmlFor="field-options" error={error}>
      <Textarea id="field-options" value={value} onChange={(e) => onChange(e.target.value)} placeholder={t('settings.fields.optionsHint')} data-testid="field-options" />
    </FieldRow>
  );
}

export interface FieldDialogProps {
  open: boolean;
  kind: string;
  field: CustomField | null;
  folderId: string | null;
  fields: readonly CustomField[];
  folders: readonly FieldFolder[];
  onClose: () => void;
}

const NONE = '__none';

function pictureIds(options: readonly string[], images: OptionImages): Record<string, string> {
  const out: Record<string, string> = {};
  for (const option of options) {
    const image = images[option];
    if (image) out[option] = image.fileId;
  }
  return out;
}

export function FieldDialog({ open, kind, field, folderId, fields, folders, onClose }: FieldDialogProps) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState('');
  const [type, setType] = useState<FieldType>('text');
  const [folder, setFolder] = useState('');
  const [required, setRequired] = useState(false);
  const [options, setOptions] = useState('');
  const [renames, setRenames] = useState<Record<string, string>>({});
  const [images, setImages] = useState<OptionImages>({});
  const [picking, setPicking] = useState<string | null>(null);
  const [op, setOp] = useState<FormulaOp>('sum');
  const [inputs, setInputs] = useState<string[]>([]);
  const [conditionOn, setConditionOn] = useState(NONE);
  const [conditionOp, setConditionOp] = useState<ConditionOp>('is');
  const [conditionText, setConditionText] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [advanced, setAdvanced] = useState(false);

  useEffect(() => {
    if (!open) return;
    setAdvanced(false);
    setName(field?.name ?? '');
    setType(field?.type ?? 'text');
    setFolder(field?.folderId ?? folderId ?? folders[0]?.id ?? '');
    setRequired(field?.required ?? false);
    setOptions(field?.options.join('\n') ?? '');
    setRenames({});
    setImages(field?.optionImages ?? {});
    setOp((field?.formula?.op as FormulaOp | undefined) ?? 'sum');
    setInputs(field?.formula?.fieldIds ?? []);
    setConditionOn(field?.condition?.fieldId ?? NONE);
    setConditionOp(field?.condition?.op ?? 'is');
    const saved = field?.condition?.value;
    setConditionText(typeof saved === 'string' || typeof saved === 'number' || typeof saved === 'boolean' ? String(saved) : '');
    setError(null);
  }, [open, field, folderId, folders]);

  const others = fields.filter((f) => f.id !== field?.id);
  const on = others.find((f) => f.id === conditionOn);
  const optionList = optionsOf(options);
  const imageIds = pictureIds(optionList, images);
  const gone = field && CHOICE.includes(type) ? field.options.filter((o) => !optionList.includes(o)) : [];
  const fresh = optionList.filter((o) => !field?.options.includes(o));
  const newName = (option: string): string => {
    const picked = renames[option] ?? optionList[field?.options.indexOf(option) ?? -1] ?? NONE;
    return fresh.includes(picked) ? picked : NONE;
  };
  const renamedOptions = Object.fromEntries(gone.map((o) => [o, newName(o)] as const).filter(([, next]) => next !== NONE));
  const formula = type === 'calculated' ? { op, fieldIds: inputs } : undefined;
  const condition =
    conditionOn === NONE
      ? null
      : (() => {
          const value = conditionValue(on, conditionOp, conditionText);
          return { fieldId: conditionOn, op: conditionOp, ...(value === undefined ? {} : { value }) };
        })();

  const created = (): ToolInput<'custom-fields.create'> => ({
    kind,
    name: name.trim(),
    type,
    ...(folder ? { folderId: folder } : {}),
    required,
    ...(CHOICE.includes(type) ? { options: optionList } : {}),
    ...(CHOICE.includes(type) && Object.keys(imageIds).length ? { optionImages: imageIds } : {}),
    ...(formula ? { formula } : {}),
    ...(condition ? { condition } : {}),
  });

  const changes = (current: CustomField): ToolInput<'custom-fields.update'> => {
    const next: ToolInput<'custom-fields.update'> = { id: current.id };
    if (name.trim() !== current.name) next.name = name.trim();
    if (type !== current.type) next.type = type;
    if (folder !== current.folderId) next.folderId = folder;
    if (required !== current.required) next.required = required;
    if (CHOICE.includes(type) && JSON.stringify(optionList) !== JSON.stringify(current.options)) next.options = optionList;
    if (Object.keys(renamedOptions).length) next.renamedOptions = renamedOptions;
    if (CHOICE.includes(type) && JSON.stringify(imageIds) !== JSON.stringify(pictureIds(optionList, current.optionImages ?? {}))) next.optionImages = imageIds;
    if (formula && JSON.stringify(formula) !== JSON.stringify(current.formula)) next.formula = formula;
    if (JSON.stringify(condition) !== JSON.stringify(current.condition)) next.condition = condition;
    return next;
  };

  const save = async () => {
    const update = field ? changes(field) : null;
    if (update && Object.keys(update).length === 1) return onClose();
    setBusy(true);
    setError(null);
    const onError = (caught: ToolCallError) => {
      setError(caught);
      return true;
    };
    const result = update
      ? await change({ tool: 'custom-fields.update', input: update, done: (saved) => t('settings.fields.changed', { field: saved.name }), refresh: ['custom-fields.list'], onError })
      : await change({ tool: 'custom-fields.create', input: created(), done: (saved) => t('settings.fields.added', { field: saved.name }), refresh: ['custom-fields.list'], onError });
    setBusy(false);
    if (result.ok) onClose();
  };

  const problem = (path: string) => error?.fieldMessage(path) ?? null;
  const named = new Set(['name', 'type', 'folderId', 'options', 'renamedOptions', 'optionImages', 'formula', 'condition']);
  const general = error && !error.body.fields?.some((f) => named.has(f.path.split('.')[0] ?? '')) ? error.message : null;

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent
        title={field ? t('settings.fields.edit', { field: field.name }) : t('settings.fields.new')}
        closeLabel={t('shell.close')}
        className="max-w-180"
      >
        <form
          className="flex flex-col gap-1"
          data-testid="field-dialog"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {general ? <Notice tone="danger" title={t('settings.refusedTitle')} description={general} /> : null}
          <FieldRow label={t('settings.fields.name')} htmlFor="field-name" error={problem('name')}>
            <Input id="field-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} aria-invalid={problem('name') ? true : undefined} />
          </FieldRow>
          {field ? (
            <div className="flex flex-col gap-1">
              <Button type="button" size="sm" variant="ghost" className="self-start" aria-expanded={advanced} onClick={() => setAdvanced(!advanced)} data-testid="field-advanced">
                <Icon icon={advanced ? ChevronDown : ChevronRight} size="sm" className="rtl:-scale-x-100" />
                {t('settings.fields.advanced')}
              </Button>
              {advanced ? (
                <FieldRow label={t('settings.fields.key')}>
                  <Mono className="flex min-h-control items-center text-text-secondary">{field.key}</Mono>
                </FieldRow>
              ) : null}
            </div>
          ) : null}
          <FieldRow label={t('settings.fields.type')} htmlFor="field-type" error={problem('type')}>
            <Choice id="field-type" testId="field-type" value={type} onChange={setType} options={FIELD_TYPES.map((value) => ({ value, label: t(fieldTypeText(value)) }))} />
          </FieldRow>
          <FieldRow label={t('settings.fields.folder')} htmlFor="field-folder" error={problem('folderId')}>
            <Choice id="field-folder" value={folder} onChange={setFolder} options={folders.map((f) => ({ value: f.id, label: f.name }))} />
          </FieldRow>
          <FieldRow label={t('settings.fields.required')} htmlFor="field-required">
            <div className="flex min-h-control items-center">
              <Switch id="field-required" checked={required} onCheckedChange={setRequired} />
            </div>
          </FieldRow>
          {CHOICE.includes(type) ? <OptionsRow value={options} onChange={setOptions} error={problem('options')} /> : null}
          {fresh.length
            ? gone.map((option) => (
                <FieldRow key={option} label={t('settings.fields.optionGone', { option })} htmlFor={`option-gone-${option}`} error={problem(`renamedOptions.${option}`)}>
                  <Choice
                    id={`option-gone-${option}`}
                    testId="option-gone"
                    value={newName(option)}
                    onChange={(next) => setRenames((r) => ({ ...r, [option]: next }))}
                    options={[...fresh.map((next) => ({ value: next, label: t('settings.fields.optionBecomes', { option: next }) })), { value: NONE, label: t('settings.fields.optionStays') }]}
                  />
                </FieldRow>
              ))
            : null}
          {CHOICE.includes(type) && optionList.length ? (
            <FieldRow label={t('settings.fields.optionImages')} error={problem('optionImages')}>
              <ul className="flex flex-col gap-1" data-testid="field-option-images">
                {optionList.map((option) => {
                  const image = images[option];
                  return (
                    <li key={option} className="flex min-h-control items-center gap-2">
                      {image ? <OptionImage url={image.url} size="lg" /> : null}
                      <span className="min-w-0 flex-1 truncate text-body text-text">{option}</span>
                      <Button type="button" variant="ghost" size="sm" onClick={() => setPicking(option)}>
                        <Icon icon={ImagePlus} size="sm" />
                        {image ? t('settings.fields.changeImage') : t('settings.fields.addImage')}
                      </Button>
                      {image ? (
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon-sm"
                          aria-label={t('settings.fields.removeImage', { option })}
                          onClick={() => setImages(Object.fromEntries(Object.entries(images).filter(([o]) => o !== option)))}
                        >
                          <Icon icon={X} size="sm" />
                        </Button>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
              <MediaPicker
                open={picking !== null}
                onOpenChange={(next) => (next ? null : setPicking(null))}
                accept="image/*"
                onPick={(files) => {
                  const file = files[0];
                  if (file && picking !== null) setImages({ ...images, [picking]: { fileId: file.id, url: file.url } });
                  setPicking(null);
                }}
              />
            </FieldRow>
          ) : null}
          {type === 'calculated' ? (
            <FieldRow label={t('settings.fields.formula')} htmlFor="field-formula" error={problem('formula')}>
              <div className="flex flex-col gap-2">
                <Choice id="field-formula" value={op} onChange={setOp} options={FORMULA_OPS.map((value) => ({ value, label: t(`settings.formula.${value}` as MessageKey) }))} />
                <div className="flex flex-col gap-1" role="group" aria-label={t('settings.fields.formulaInputs')}>
                  {formulaInputs(fields, op, field?.id ?? null).map((f) => {
                    const id = `formula-${f.id}`;
                    return (
                      <label key={f.id} htmlFor={id} className="flex h-control items-center gap-2 text-body">
                        <Checkbox id={id} checked={inputs.includes(f.id)} onCheckedChange={(v) => setInputs((c) => (v === true ? [...c, f.id] : c.filter((x) => x !== f.id)))} />
                        {f.name}
                      </label>
                    );
                  })}
                </div>
              </div>
            </FieldRow>
          ) : null}
          <FieldRow label={t('settings.fields.showWhen')} htmlFor="field-condition" error={problem('condition')}>
            <div className="flex flex-col gap-2">
              <Choice
                id="field-condition"
                testId="field-condition"
                value={conditionOn}
                onChange={setConditionOn}
                options={[{ value: NONE, label: t('settings.fields.always') }, ...others.map((f) => ({ value: f.id, label: f.name }))]}
              />
              {conditionOn !== NONE ? (
                <div className="flex gap-2">
                  <Choice
                    id="field-condition-op"
                    value={conditionOp}
                    onChange={setConditionOp}
                    options={CONDITION_OPS.filter((o) => o !== 'more_than' || (on && NUMERIC.includes(on.type))).map((value) => ({ value, label: t(`settings.condition.${value}` as MessageKey) }))}
                  />
                  {conditionOp === 'not_empty' ? null : on?.type === 'checkbox' ? (
                    <Choice
                      id="field-condition-value"
                      value={conditionText === 'false' ? 'false' : 'true'}
                      onChange={setConditionText}
                      options={[
                        { value: 'true', label: t('settings.condition.ticked') },
                        { value: 'false', label: t('settings.condition.unticked') },
                      ]}
                    />
                  ) : on && CHOICE.includes(on.type) ? (
                    <Choice id="field-condition-value" value={conditionText || (on.options[0] ?? '')} onChange={setConditionText} options={on.options.map((o) => ({ value: o, label: o }))} />
                  ) : (
                    <Input
                      aria-label={t('settings.condition.value')}
                      type={conditionOp === 'more_than' || (on && NUMERIC.includes(on.type)) ? 'number' : 'text'}
                      value={conditionText}
                      onChange={(e) => setConditionText(e.target.value)}
                    />
                  )}
                </div>
              ) : null}
            </div>
          </FieldRow>
          <DialogButtons busy={busy} disabled={!name.trim()} onCancel={onClose} submit={field ? t('records.save') : t('settings.fields.add')} />
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function FolderDialog({ open, kind, folder, onClose }: { open: boolean; kind: string; folder: FieldFolder | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (open) {
      setName(folder?.name ?? '');
      setError(null);
    }
  }, [open, folder]);

  const save = async () => {
    if (folder && name.trim() === folder.name) return onClose();
    setBusy(true);
    const result = await change({
      tool: folder ? 'custom-field-folders.update' : 'custom-field-folders.create',
      input: folder ? { id: folder.id, name: name.trim() } : { kind, name: name.trim() },
      done: (saved) => (folder ? t('settings.folders.renamed', { folder: saved.name }) : t('settings.folders.added', { folder: saved.name })),
      refresh: ['custom-fields.list', 'contacts.layout.get'],
      onError: (caught) => {
        setError(caught.fieldMessage('name') ?? caught.message);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) onClose();
  };

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={folder ? t('settings.folders.rename') : t('settings.folders.new')} closeLabel={t('shell.close')}>
        <form
          className="flex flex-col gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <FieldRow label={t('settings.folders.name')} htmlFor="folder-name" error={error}>
            <Input id="folder-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} aria-invalid={error ? true : undefined} />
          </FieldRow>
          <DialogButtons busy={busy} disabled={!name.trim()} onCancel={onClose} submit={folder ? t('records.save') : t('settings.folders.add')} />
        </form>
      </DialogContent>
    </Dialog>
  );
}

const USED_BY: Record<string, MessageKey> = {
  'smart-list': 'settings.fields.usedBySmartList',
  workflow: 'settings.fields.usedByWorkflow',
  snippet: 'settings.fields.usedBySnippet',
  'email-template': 'settings.fields.usedByEmailTemplate',
  form: 'settings.fields.usedByForm',
};

export function DeleteFieldsDialog({ fields, onClose }: { fields: readonly CustomField[]; onClose: (deleted: boolean) => void }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const open = fields.length > 0;
  const usage = useToolQuery('custom-fields.usage', open ? { ids: fields.map((f) => f.id) } : null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => setError(null), [fields]);

  const remove = async () => {
    setBusy(true);
    const result = await change({
      tool: 'custom-fields.delete',
      input: { ids: fields.map((f) => f.id) },
      done: (out) => t('settings.fields.deleted', { count: format.number(out.deleted.length) }),
      refresh: ['custom-fields.list'],
      onError: (caught) => {
        setError(caught.body.fields?.map((f) => f.message).join(' ') ?? caught.message);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) onClose(true);
  };

  const usedBy = (u: { kind: string; name: string }): ReactNode => t(USED_BY[u.kind] ?? 'settings.fields.usedByField', { name: u.name });

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose(false))}>
      <DialogContent title={t('settings.fields.deleteTitle', { count: format.number(fields.length) })} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3" data-testid="delete-fields-dialog">
          {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error} /> : null}
          {usage.error ? <ReadNotice title={t('settings.readError')} error={usage.error} /> : null}
          <ul className="flex flex-col divide-y divide-border rounded-md border border-border">
            {fields.map((field) => {
              const found = usage.data?.fields.find((f) => f.id === field.id);
              return (
                <li key={field.id} className="flex flex-col gap-1 px-3 py-2">
                  <span className="text-body-medium text-text">{field.name}</span>
                  {found ? (
                    <>
                      <span className="text-small text-text-secondary" data-testid="field-usage">
                        {t('settings.fields.holdsValues', { count: format.number(found.values) })}
                      </span>
                      {found.usedBy.map((u) => (
                        <span key={u.id} className="text-small text-text-muted">
                          {usedBy(u)}
                        </span>
                      ))}
                    </>
                  ) : (
                    <Skeleton className="w-40" />
                  )}
                </li>
              );
            })}
          </ul>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => onClose(false)}>
              {t('records.cancel')}
            </Button>
            <Button variant="danger" disabled={busy || !usage.data} onClick={() => void remove()} data-testid="confirm-delete">
              {t('settings.fields.deleteConfirm')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

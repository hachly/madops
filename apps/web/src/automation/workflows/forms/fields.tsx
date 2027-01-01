// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, FieldRow, Input, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { createContext, useId, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../../api/api-context.tsx';
import { useOwnCurrency } from '../../../api/boot.ts';
import { useApp } from '../../../app-context.tsx';
import { contactKind } from '../../../records/kinds.ts';
import { allFields } from '../../../records/values.tsx';
import { fieldById, lineAdapter } from '../../../money/email/write-adapters.ts';
import { PipelinePicker, StagePicker, usePipelines } from '../../../shared/pipeline-picker.tsx';
import { useNewPipeline } from './create-in-place.tsx';
import { caretAfter, MergeFieldPicker, textBox, withMergeFieldAt } from '../../../shared/merge-fields.tsx';
import { textareaAdapter, WriteWithAi, type WritePlace } from '../../../shared/write-with-ai.tsx';
import type { Definition, Step } from '../types.ts';

export function OpportunityPipelineFields({ pipelineId, stageId, onPipeline, onStage, readOnly }: {
  pipelineId: string;
  stageId?: string;
  onPipeline: (id: string) => void;
  onStage?: (id: string | null) => void;
  readOnly: boolean;
}) {
  const { t } = useApp();
  const { pipelines } = usePipelines([], Boolean(onStage && pipelineId));
  const newPipeline = useNewPipeline(onPipeline);
  return (
    <>
      {readOnly ? null : newPipeline.dialog}
      <Field label={t('automation.panel.pipeline')}>
        {(id) => (
          <PipelinePicker
            id={id}
            label={t('automation.panel.pipeline')}
            placeholder={t('automation.panel.choose')}
            value={pipelineId || null}
            disabled={readOnly}
            onChange={(next) => {
              if (next !== null && next !== pipelineId) onPipeline(next);
            }}
            {...(readOnly ? {} : { footer: newPipeline.footer })}
          />
        )}
      </Field>
      {onStage && pipelines.some((p) => p.id === pipelineId) ? (
        <Field label={t('automation.panel.stage')}>
          {(id) => <StagePicker id={id} pipelineId={pipelineId} value={stageId || null} onChange={onStage} label={t('automation.panel.stage')} none={t('automation.panel.firstStage')} disabled={readOnly} />}
        </Field>
      ) : null}
    </>
  );
}

export interface FormProps {
  step: Step;
  definition: Definition;
  set: (change: Record<string, unknown>, soon?: boolean) => void;
  readOnly: boolean;
  onRemoveBranch: (branchId: string, change?: Record<string, unknown>, asked?: boolean) => void;
}

export const StepPlace = createContext<{ stepId: string; insertBefore: (choiceId: string) => string | null } | null>(null);

export const str = (value: unknown): string => (typeof value === 'string' ? value : '');
export const num = (value: unknown): number | undefined => (typeof value === 'number' && Number.isFinite(value) ? value : undefined);

export function useBusinessCurrency(): string | undefined {
  const { accountScope } = useApi();
  const own = useOwnCurrency();
  return accountScope ? undefined : own;
}

export function useStartCurrency(): string | undefined {
  const { accountScope } = useApi();
  return useOwnCurrency() ?? (accountScope ? 'USD' : undefined);
}

export const lines = (value: unknown): string => (Array.isArray(value) ? (value as unknown[]).map(str).join('\n') : '');
export const fromLines = (value: string): string[] =>
  value
    .split(/[\n,]/)
    .map((v) => v.trim())
    .filter(Boolean);
export const omit = (input: Record<string, unknown>, ...keys: string[]): Record<string, unknown> => Object.fromEntries(Object.entries(input).filter(([k]) => !keys.includes(k)));

export const obj = (value: unknown): Record<string, unknown> => (value !== null && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : {});
export const ids = (value: unknown): string[] => (Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : []);

export function Field({ label, children, hint }: { label: string; children: (id: string) => ReactNode; hint?: string }) {
  const id = useId();
  return (
    <FieldRow label={label} htmlFor={id}>
      <div className="flex flex-col gap-1">
        {children(id)}
        {hint ? <p className="text-caption text-text-muted">{hint}</p> : null}
      </div>
    </FieldRow>
  );
}

export function Choice<T extends string>({
  label,
  value,
  options,
  onChange,
  words,
  disabled,
  placeholder,
  hint,
}: {
  label: string;
  value: T | '';
  options: readonly T[];
  onChange: (v: T) => void;
  words: (v: T) => string;
  disabled?: boolean;
  placeholder?: string;
  hint?: string;
}) {
  return (
    <Field label={label} {...(hint ? { hint } : {})}>
      {(id) => (
        <Select value={value} onValueChange={(v) => onChange(v as T)} {...(disabled ? { disabled } : {})}>
          <SelectTrigger id={id} aria-label={label}>
            <SelectValue {...(placeholder ? { placeholder } : {})} />
          </SelectTrigger>
          <SelectContent>
            {options.map((o) => (
              <SelectItem key={o} value={o}>
                {words(o)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
    </Field>
  );
}

export function SwitchRow({ label, checked, onChange, disabled, hint }: { label: string; checked: boolean; onChange: (on: boolean) => void; disabled?: boolean; hint?: string }) {
  const id = useId();
  return (
    <div className="flex flex-col gap-1">
      <div className="flex items-center justify-between gap-2">
        <Label htmlFor={id}>{label}</Label>
        <Switch id={id} checked={checked} {...(disabled ? { disabled } : {})} onCheckedChange={onChange} />
      </div>
      {hint ? <p className="text-caption text-text-muted">{hint}</p> : null}
    </div>
  );
}

export function TextField({
  label,
  value,
  onChange,
  readOnly,
  hint,
  multiline,
  rows,
  mono,
  merge = true,
  mergeFor,
  placeholder,
  type,
  write,
  place,
}: {
  label: string;
  value: string;
  onChange: (value: string, soon: boolean) => void;
  readOnly: boolean;
  hint?: string;
  multiline?: boolean;
  rows?: number;
  mono?: boolean;
  merge?: boolean;
  mergeFor?: 'message' | 'email';
  placeholder?: string;
  type?: 'text' | 'url' | 'number' | 'time' | 'date';
  write?: string;
  place?: WritePlace;
}) {
  const tools = (id: string) => {
    const pick = (field: string) => {
      const box = textBox(id);
      const put = withMergeFieldAt(value, field, box);
      onChange(put.text, false);
      caretAfter(box, put.caret);
    };
    const picker = merge && !readOnly ? <MergeFieldPicker {...(mergeFor ? { for: mergeFor } : {})} onPick={pick} /> : null;
    if (!write || readOnly) return picker;
    return (
      <div className="flex flex-wrap items-center gap-1">
        {picker}
        <WriteWithAi adapter={multiline ? textareaAdapter(fieldById(id, HTMLTextAreaElement), () => value, (next) => onChange(next, false)) : lineAdapter(fieldById(id, HTMLInputElement), () => value, (next) => onChange(next, false))} place={place} testId={write} />
      </div>
    );
  };
  return (
    <Field label={label} {...(hint ? { hint } : {})}>
      {(id) => (
        <>
          {multiline ? (
            <Textarea
              id={id}
              rows={rows ?? (mono ? 10 : 4)}
              className={mono ? 'font-mono text-mono-small' : ''}
              value={value}
              readOnly={readOnly}
              {...(placeholder ? { placeholder } : {})}
              onChange={(e) => onChange(e.target.value, true)}
            />
          ) : (
            <Input id={id} type={type ?? 'text'} value={value} readOnly={readOnly} {...(placeholder ? { placeholder } : {})} onChange={(e) => onChange(e.target.value, true)} />
          )}
          {tools(id)}
        </>
      )}
    </Field>
  );
}

export function NumberField({ label, value, onChange, readOnly, min, max, hint }: { label: string; value: number | undefined; onChange: (value: number | undefined) => void; readOnly: boolean; min?: number; max?: number; hint?: string }) {
  return (
    <Field label={label} {...(hint ? { hint } : {})}>
      {(id) => (
        <Input
          id={id}
          type="number"
          {...(min === undefined ? {} : { min })}
          {...(max === undefined ? {} : { max })}
          value={value ?? ''}
          readOnly={readOnly}
          onChange={(e) => onChange(e.target.value === '' ? undefined : Math.trunc(Number(e.target.value)))}
        />
      )}
    </Field>
  );
}

export function ContactFieldPicker({ label, value, onChange, readOnly, hint }: { label: string; value: string; onChange: (key: string | undefined) => void; readOnly: boolean; hint?: string }) {
  const { t } = useApp();
  const custom = useToolQuery('custom-fields.list', { kind: 'contact' }).data?.fields;
  const fields = allFields(contactKind, custom ?? [])
    .filter((ref) => ref.source === 'custom' || ref.field.editable)
    .map((ref) => ({ id: ref.field.key, label: ref.source === 'standard' ? t(ref.field.label) : ref.field.name }));
  return (
    <Field label={label} {...(hint ? { hint } : {})}>
      {(id) => (
        <Combobox
          id={id}
          options={fields}
          value={value || null}
          {...(custom ? { valueLabel: t('automation.trigger.gone') } : {})}
          disabled={readOnly}
          onValueChange={(key) => onChange(key ?? undefined)}
          text={{ label, placeholder: t('automation.panel.cond.pickField'), search: t('automation.panel.cond.searchFields'), empty: t('automation.panel.cond.noFields') }}
        />
      )}
    </Field>
  );
}

export function Section({ title, children, testId }: { title: string; children: ReactNode; testId?: string }) {
  return (
    <section className="flex flex-col gap-3 border-t border-border pt-3" {...(testId ? { 'data-testid': testId } : {})}>
      <h3 className="text-small-medium text-text-secondary">{title}</h3>
      {children}
    </section>
  );
}

const NONE = '\u0000none';

export function Named({ label, value, items, onChange, readOnly, none, hint }: { label: string; value: string; items: readonly { id: string; name: string }[] | undefined; onChange: (id: string | undefined) => void; readOnly: boolean; none?: string; hint?: string }) {
  const { t } = useApp();
  return (
    <Field label={label} {...(hint ? { hint } : {})}>
      {(id) => (
        <Select value={value || (none ? NONE : '')} disabled={readOnly} onValueChange={(v) => onChange(v === NONE ? undefined : v)}>
          <SelectTrigger id={id} aria-label={label}>
            <SelectValue placeholder={t('automation.panel.choose')} />
          </SelectTrigger>
          <SelectContent>
            {none ? <SelectItem value={NONE}>{none}</SelectItem> : null}
            {value && items && !items.some((i) => i.id === value) ? <SelectItem value={value}>{t('automation.trigger.gone')}</SelectItem> : null}
            {items?.map((i) => (
              <SelectItem key={i.id} value={i.id}>
                {i.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
    </Field>
  );
}

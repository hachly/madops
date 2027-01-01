// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { FieldRow } from '@mados/ui';
import { useApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useToast } from '../shell/toasts.tsx';
import { uploadOf } from './field-files.tsx';
import { Editable } from './page/editable.tsx';
import type { CustomField } from './types.ts';
import { isEmpty } from './values.tsx';

type Fields = Record<string, unknown>;

export function conditionHolds(field: CustomField, fields: readonly CustomField[], values: Fields): boolean {
  const condition = field.condition;
  if (!condition) return true;
  const other = fields.find((f) => f.id === condition.fieldId);
  if (!other) return false;
  const value = values[other.key];
  switch (condition.op) {
    case 'not_empty':
      return !isEmpty(value) && value !== false;
    case 'more_than':
      return typeof value === 'number' && typeof condition.value === 'number' && value > condition.value;
    default:
      return JSON.stringify(value) === JSON.stringify(condition.value);
  }
}

export function askedFields(custom: readonly CustomField[], typed: Fields, every = false): CustomField[] {
  return custom.filter((f) => f.type !== 'calculated' && (every || f.required) && conditionHolds(f, custom, typed));
}

export function lacks(field: CustomField, typed: Fields): boolean {
  return field.required && field.type !== 'checkbox' && isEmpty(typed[field.key]);
}

export interface NewFile {
  fieldId: string;
  file: File;
}

export function givenFields(asked: readonly CustomField[], typed: Fields): { fields: Fields; files: NewFile[] } {
  const fields: Fields = {};
  const files: NewFile[] = [];
  for (const field of asked) {
    const value = typed[field.key] ?? (field.required && field.type === 'checkbox' ? false : null);
    if (value instanceof File) files.push({ fieldId: field.id, file: value });
    else if (!isEmpty(value)) fields[field.key] = value;
  }
  return { fields, files };
}

export function useNewFiles(): (recordId: string, files: readonly NewFile[]) => Promise<void> {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  return async (recordId, files) => {
    for (const { fieldId, file } of files) {
      try {
        await api.change('records.files.upload', await uploadOf(recordId, file, { fieldId }));
      } catch (error) {
        toast({ message: t('records.files.notUploaded', { name: file.name, reason: (error as Error).message }), tone: 'danger' });
      }
    }
  };
}

export function NewField({ field, typed, id, label, error, autoFocus = false, onChange }: { field: CustomField; typed: Fields; id: string; label: string; error: string | undefined; autoFocus?: boolean; onChange: (value: unknown) => void }) {
  return (
    <FieldRow label={label} htmlFor={id} error={error} data-testid="panel-input" data-key={field.key}>
      <Editable
        form
        autoFocus={autoFocus}
        of={{ source: 'custom', field }}
        row={{ id: 'new', version: 0, ownerId: null, followerIds: [], tags: [], fields: typed, createdAt: '', deletedAt: null }}
        id={id}
        label={field.name}
        invalid={error !== undefined}
        onSave={onChange}
      />
    </FieldRow>
  );
}

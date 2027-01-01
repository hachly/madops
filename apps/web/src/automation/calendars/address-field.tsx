// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addressText } from '@mados/shared';
import { Button, FieldRow, Icon, Input } from '@mados/ui';
import { MapPin } from 'lucide-react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { customObjectKind } from '../../records/kinds.ts';
import type { RecordRow } from '../../records/types.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';

type CustomObject = ToolOutput<'custom-objects.list'>['objects'][number];

export const directionsTo = (address: string) => `https://www.google.com/maps/dir/?api=1&destination=${encodeURIComponent(address)}`;

export const contactAddress = (row: Readonly<Record<string, unknown>> | null | undefined): string | null => addressText(row?.['address']);

const part = (object: CustomObject, words: RegExp) => object.fields.find((f) => (f.type === 'text' || f.type === 'long-text') && words.test(f.name));

function addressIn(object: CustomObject, row: RecordRow | null): string {
  const fields: Record<string, unknown> = row?.['fields'] ?? {};
  const read = (field: CustomObject['fields'][number] | undefined) => {
    const value = field && (field.key === object.nameFieldKey ? row?.['name'] : fields[field.key]);
    return typeof value === 'string' ? value.trim() : '';
  };
  return [read(part(object, /address/i)), read(part(object, /^(city|town)$/i))].filter(Boolean).join(', ');
}

export function AddressField({ id, value, onChange, theirs, error = null }: { id: string; value: string; onChange: (address: string) => void; theirs: string | null; error?: string | null }) {
  const { t } = useApp();
  const objects = useToolQuery('custom-objects.list', {});
  return (
    <div className="flex flex-col gap-2 sm:col-span-2">
      <FieldRow label={t('calendars.editor.location.address')} htmlFor={id} error={error}>
        <Input id={id} value={value} onChange={(e) => onChange(e.target.value)} placeholder={t('calendars.editor.location.addressPlaceholder')} maxLength={500} data-testid={id} />
      </FieldRow>
      {theirs && theirs !== value ? (
        <Button type="button" size="sm" variant="ghost" className="max-w-full self-start" onClick={() => onChange(theirs)} data-testid={`${id}-theirs`}>
          <Icon icon={MapPin} size="xs" />
          <span className="truncate">{theirs}</span>
        </Button>
      ) : null}
      {(objects.data?.objects ?? [])
        .filter((o) => part(o, /address/i))
        .map((o) => (
          <RecordPicker key={o.id} kind={customObjectKind(o)} value={null} onChange={(_, row) => onChange(addressIn(o, row))} label={o.plural} placeholder={t('calendars.dialog.addressFrom', { kind: o.singular })} />
        ))}
    </div>
  );
}

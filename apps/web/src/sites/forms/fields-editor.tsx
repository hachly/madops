// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { CONTACT_FIELDS, FIELD_TYPES, type FieldType, type FormField } from '@mados/shared/form-fields';
import { Button, FieldRow, Input, Notice } from '@mados/ui';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useCustomerWords } from '../../i18n/customer-words.ts';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { useAllProducts } from '../../money/payments/commerce-data.ts';
import { QuestionsEditor, freshKey, type FieldPatch, type QuestionFeature } from '../../shared/questions/questions-editor.tsx';
import { FORM_READS, usePaidInto } from './common.ts';
import type { Form } from './types.ts';

const DELIVERY = [
  { part: 'name', only: 'text' },
  { part: 'phone', only: 'phone' },
  { part: 'address', only: 'address' },
  { part: 'day', only: 'date' },
  { part: 'note', only: 'text' },
] as const;

function defaultMap(type: FieldType, fields: readonly FormField[], ships: boolean): string | null {
  const to = type === 'address' && ships ? 'delivery.address' : type === 'email' || type === 'phone' || type === 'address' ? `contact.${type}` : null;
  return to !== null && !fields.some((f) => f.mapTo === to) ? to : null;
}

export function FieldsEditor({ form, onPending, error, setError }: { form: Form; onPending: (fields: FormField[] | null) => void; error: ToolCallError | null; setError: (error: ToolCallError | null) => void }) {
  const { t } = useApp();
  const forCustomers = useCustomerWords();
  const act = useAct();
  const [fields, setFields] = useState<FormField[]>(form.fields);
  const [busy, setBusy] = useState(false);
  const custom = useToolQuery('custom-fields.list', { kind: 'contact' });
  const [seen, setSeen] = useState(form.version);
  if (seen !== form.version) {
    setSeen(form.version);
    setFields(form.fields);
  }
  const paidInto = usePaidInto(form, fields);
  const sold = fields.flatMap((f) => f.payment?.priceIds ?? []);
  const catalogue = useAllProducts(sold);
  const ships = sold.some((id) => catalogue.prices.get(id)?.product.ships);
  const dirty = JSON.stringify(fields) !== JSON.stringify(form.fields);
  const guard = useLeaveGuard(() => dirty, { place: (search) => search['view'] ?? 'fields' });
  useEffect(() => onPending(dirty ? fields : null), [dirty, fields, onPending]);
  useEffect(() => () => setError(null), [setError]);

  const save = async () => {
    setBusy(true);
    setError(null);
    await act({
      tool: 'sites.forms.update',
      input: { id: form.id, fields, ...paidInto },
      done: () => t('sites.form.saved'),
      refresh: FORM_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
  };

  const problems = error?.body.fields ?? [];
  const general = error && !problems.some((p) => p.path.startsWith('fields.')) ? error : null;
  const features: QuestionFeature[] = ['key', 'required', ...(form.contactless ? [] : (['mapTo'] as const)), 'prefill', 'conditions', ...(form.kind === 'survey' ? (['slide'] as const) : []), 'terms', 'adTracking'];
  const delivery = DELIVERY.map(({ part, only }) => ({ value: `delivery.${part}`, label: t(`sites.deliveryField.${part}`), only }));
  const mapChoices = [...(ships ? delivery : delivery.filter((choice) => fields.some((f) => f.mapTo === choice.value))), ...CONTACT_FIELDS.map((key) => ({ value: `contact.${key}`, label: t(`sites.contactField.${key}` as MessageKey), ...(key === 'address' ? { only: 'address' as const } : {}) })), ...(custom.data?.fields ?? []).map((f) => ({ value: `contact.${f.key}`, label: f.name, file: f.type === 'file' }))];

  return (
    <section className="flex max-w-3xl flex-col gap-3" data-testid="form-fields" aria-labelledby="form-fields-title">
      {guard.question}
      <QuestionsEditor
        value={fields}
        onChange={setFields}
        types={FIELD_TYPES}
        features={features}
        problems={problems}
        mapChoices={mapChoices}
        newField={(type, all) => {
          const mapTo = defaultMap(type, all, ships);
          return { key: freshKey(type, all), label: forCustomers(`shared.questions.type.${type}` as MessageKey), type, ...(mapTo ? { mapTo } : {}), ...(type === 'choice' ? { options: [] } : {}) };
        }}
        extras={(field, index, patch) => (form.kind === 'quiz' && field.type === 'choice' && (field.options ?? []).length > 0 ? <QuizScores field={field} index={index} onChange={patch} /> : null)}
        words={{ add: t('sites.form.addField') }}
        lead={
          <h2 id="form-fields-title" className="text-title-sm text-text">
            {t('sites.form.fields')}
          </h2>
        }
        notices={form.warnings.some((w) => w.field !== 'emailTo') ? <Notice tone="warning" title={t('sites.form.warnings')} description={form.warnings.filter((w) => w.field !== 'emailTo').map((w) => w.message).join(' ')} /> : null}
      />
      {general ? <Notice tone="danger" title={t('sites.form.notSaved')} description={general.message} data-testid="form-save-error" /> : null}
      <div className="flex items-center justify-end gap-2">
        <Button
          variant="ghost"
          disabled={!dirty || busy}
          onClick={() => {
            setFields(form.fields);
            setError(null);
          }}
        >
          {t('sites.form.discard')}
        </Button>
        <Button variant="primary" disabled={!dirty || busy} onClick={() => void save()} data-testid="fields-save">
          {t('records.save')}
        </Button>
      </div>
    </section>
  );
}

function QuizScores({ field, index, onChange }: { field: FormField; index: number; onChange: (next: FieldPatch) => void }) {
  const { t } = useApp();
  const scores = field.scoring ?? {};
  return (
    <FieldRow label={t('sites.field.scores')}>
      <div className="flex flex-col gap-1">
        {(field.options ?? []).map((option, i) => (
          <label key={option} className="flex items-center gap-2 text-body">
            <span className="min-w-0 flex-1 truncate">{option}</span>
            <Input
              id={`field-${index}-score-${i}`}
              className="w-24"
              aria-label={t('sites.field.scoreFor', { option })}
              value={scores[option] === undefined ? '' : String(scores[option])}
              onChange={(e) => {
                const next = { ...scores };
                const text = e.target.value.trim();
                if (text === '') delete next[option];
                else next[option] = Number.isFinite(Number(text)) ? Number(text) : text;
                onChange({ scoring: Object.keys(next).length > 0 ? next : undefined });
              }}
            />
          </label>
        ))}
      </div>
    </FieldRow>
  );
}

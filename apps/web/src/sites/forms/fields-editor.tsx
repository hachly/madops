// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { FIELD_TYPES, type FieldType, type FormField } from '@mados/shared/form-fields';
import { Button, FieldRow, Input, Notice } from '@mados/ui';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { QuestionsEditor, freshKey, type FieldPatch, type QuestionFeature } from '../../shared/questions/questions-editor.tsx';
import { FORM_READS } from './common.ts';
import { CONTACT_FIELDS, type Form } from './types.ts';

function defaultMap(type: FieldType, fields: readonly FormField[]): string | null {
  const to = type === 'email' ? 'contact.email' : type === 'phone' ? 'contact.phone' : null;
  return to !== null && !fields.some((f) => f.mapTo === to) ? to : null;
}

export function FieldsEditor({ form, onPending }: { form: Form; onPending?: (fields: FormField[] | null) => void }) {
  const { t } = useApp();
  const act = useAct();
  const [fields, setFields] = useState<FormField[]>(form.fields);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const custom = useToolQuery('custom-fields.list', { kind: 'contact' });
  const [seen, setSeen] = useState(form.version);
  if (seen !== form.version) {
    setSeen(form.version);
    setFields(form.fields);
  }
  const dirty = JSON.stringify(fields) !== JSON.stringify(form.fields);
  useEffect(() => onPending?.(dirty ? fields : null), [dirty, fields, onPending]);

  const save = async () => {
    setBusy(true);
    setError(null);
    await act({
      tool: 'sites.forms.update',
      input: { id: form.id, fields },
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
  const features: QuestionFeature[] = ['key', 'required', ...(form.contactless ? [] : (['mapTo'] as const)), 'prefill', 'conditions', ...(form.kind === 'survey' ? (['slide'] as const) : []), 'terms'];
  const mapChoices = [...CONTACT_FIELDS.map((key) => ({ value: `contact.${key}`, label: t(`sites.contactField.${key}` as MessageKey) })), ...(custom.data?.fields ?? []).map((f) => ({ value: `contact.${f.key}`, label: f.name }))];

  return (
    <section className="flex max-w-3xl flex-col gap-3" data-testid="form-fields" aria-labelledby="form-fields-title">
      <QuestionsEditor
        value={fields}
        onChange={setFields}
        types={FIELD_TYPES}
        features={features}
        problems={problems}
        mapChoices={mapChoices}
        newField={(type, all) => {
          const mapTo = defaultMap(type, all);
          return { key: freshKey(type, all), label: t(`shared.questions.type.${type}` as MessageKey), type, ...(mapTo ? { mapTo } : {}), ...(type === 'choice' ? { options: [] } : {}) };
        }}
        extras={(field, index, patch) => (form.kind === 'quiz' && field.type === 'choice' && (field.options ?? []).length > 0 ? <QuizScores field={field} index={index} onChange={patch} /> : null)}
        words={{ add: t('sites.form.addField') }}
        lead={
          <h2 id="form-fields-title" className="text-title-sm text-text">
            {t('sites.form.fields')}
          </h2>
        }
        notices={
          <>
            {general ? <Notice tone="danger" title={t('sites.form.notSaved')} description={general.message} data-testid="form-save-error" /> : null}
            {form.warnings.some((w) => w.field !== 'emailTo') ? <Notice tone="warning" title={t('sites.form.warnings')} description={form.warnings.filter((w) => w.field !== 'emailTo').map((w) => w.message).join(' ')} /> : null}
          </>
        }
      />
      <div className="flex items-center justify-end gap-2">
        <Button variant="ghost" disabled={!dirty || busy} onClick={() => setFields(form.fields)}>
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

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input } from '@mados/ui';
import { Plus, X } from 'lucide-react';
import { useApp } from '../../../app-context.tsx';
import { toolInputs, type ToolInputField } from '../trigger-kinds.ts';
import type { Trigger } from '../types.ts';
import { Choice, Field, obj, str, SwitchRow, TextField, type FormProps } from './fields.tsx';

const TYPES = ['text', 'number', 'date', 'yes-no', 'choice'] as const;
const EMPTY: ToolInputField = { name: '', type: 'text', required: true, description: '', options: [] };

export function ToolInputsField({ trigger, readOnly, onChange }: { trigger: Trigger; readOnly: boolean; onChange: (value: unknown, soon?: boolean) => void }) {
  const { t } = useApp();
  const inputs = toolInputs(trigger);
  const put = (at: number, change: Partial<ToolInputField>, soon = false) => onChange(inputs.map((input, i) => (i === at ? { ...input, ...change } : input)), soon);
  return (
    <fieldset className="flex flex-col gap-2" data-testid="tool-inputs">
      <legend className="text-small-medium text-text">{t('automation.trigger.agentTool.inputs')}</legend>
      <ul className="flex flex-col gap-2">
        {inputs.map((input, i) => (
          <li key={i} className="flex flex-col gap-2 rounded-md border border-border p-2.5" data-testid="tool-input">
            <div className="flex items-start gap-2">
              <div className="grid min-w-0 flex-1 grid-cols-2 gap-2">
                <Field label={t('automation.trigger.agentTool.inputName')}>{(id) => <Input id={id} value={input.name} maxLength={60} readOnly={readOnly} onChange={(e) => put(i, { name: e.target.value }, true)} />}</Field>
                <Choice label={t('automation.trigger.agentTool.type')} value={input.type} options={TYPES} disabled={readOnly} words={(type) => t(`automation.trigger.agentTool.type.${type}`)} onChange={(type) => put(i, { type, options: type === 'choice' ? [''] : [] })} />
              </div>
              {readOnly ? null : (
                <Button size="icon-sm" variant="ghost" aria-label={t('automation.trigger.agentTool.removeInput')} onClick={() => onChange(inputs.filter((_, n) => n !== i), false)}>
                  <Icon icon={X} size="sm" />
                </Button>
              )}
            </div>
            <Field label={t('automation.trigger.agentTool.meaning')}>{(id) => <Input id={id} value={input.description} maxLength={300} readOnly={readOnly} onChange={(e) => put(i, { description: e.target.value }, true)} />}</Field>
            {input.type === 'choice' ? (
              <Field label={t('automation.trigger.agentTool.options')}>
                {(id) => (
                  <>
                    {input.options.map((option, n) => (
                      <Input key={n} {...(n === 0 ? { id } : {})} aria-label={t('automation.trigger.agentTool.options')} value={option} readOnly={readOnly} onChange={(e) => put(i, { options: input.options.map((o, at) => (at === n ? e.target.value : o)) }, true)} />
                    ))}
                    {readOnly ? null : (
                      <Button size="sm" variant="ghost" className="self-start" onClick={() => put(i, { options: [...input.options, ''] })}>
                        <Icon icon={Plus} size="sm" />
                        {t('automation.trigger.agentTool.addOption')}
                      </Button>
                    )}
                  </>
                )}
              </Field>
            ) : null}
            <SwitchRow label={t('automation.trigger.agentTool.required')} checked={input.required} disabled={readOnly} onChange={(required) => put(i, { required })} />
          </li>
        ))}
      </ul>
      {readOnly ? null : (
        <Button size="sm" variant="ghost" className="self-start" onClick={() => onChange([...inputs, EMPTY], false)} data-testid="tool-add-input">
          <Icon icon={Plus} size="sm" />
          {t('automation.trigger.agentTool.addInput')}
        </Button>
      )}
    </fieldset>
  );
}

export function AnswerAgentForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const rows = (Array.isArray(step['rows']) ? step['rows'] : []).map(obj).map((row) => ({ name: str(row['name']), value: str(row['value']) }));
  const put = (at: number, change: Partial<(typeof rows)[number]>, soon: boolean) => set({ rows: rows.map((row, i) => (i === at ? { ...row, ...change } : row)) }, soon);
  return (
    <>
      <Choice label={t('automation.panel.answerAgent.worked')} value={step['worked'] === 'no' ? 'no' : 'yes'} options={['yes', 'no'] as const} disabled={readOnly} words={(v) => t(`automation.panel.answerAgent.${v}`)} onChange={(worked) => set({ worked }, false)} />
      <ul className="flex flex-col gap-2">
        {rows.map((row, i) => (
          <li key={i} className="flex items-start gap-2 rounded-md border border-border p-2.5" data-testid="answer-row">
            <div className="flex min-w-0 flex-1 flex-col gap-2">
              <TextField label={t('automation.panel.answerAgent.name')} value={row.name} merge={false} readOnly={readOnly} onChange={(name, soon) => put(i, { name }, soon)} />
              <TextField label={t('automation.panel.answerAgent.value')} value={row.value} readOnly={readOnly} onChange={(value, soon) => put(i, { value }, soon)} />
            </div>
            {readOnly ? null : (
              <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.answerAgent.remove')} onClick={() => set({ rows: rows.filter((_, n) => n !== i) }, false)}>
                <Icon icon={X} size="sm" />
              </Button>
            )}
          </li>
        ))}
      </ul>
      {readOnly ? null : (
        <Button size="sm" variant="ghost" className="self-start" onClick={() => set({ rows: [...rows, { name: t('automation.panel.answerAgent.first'), value: '' }] }, false)} data-testid="answer-add-row">
          <Icon icon={Plus} size="sm" />
          {t('automation.panel.answerAgent.add')}
        </Button>
      )}
      <p className="text-caption text-text-muted">{t('automation.panel.answerAgent.heard')}</p>
    </>
  );
}

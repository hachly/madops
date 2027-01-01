// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Notice } from '@mados/ui';
import { Trash2 } from 'lucide-react';
import { useApp } from '../../app-context.tsx';
import { panelKindName } from './forms/about.ts';
import { Field, StepPlace, SwitchRow } from './forms/fields.tsx';
import { useApi } from '../../api/api-context.tsx';
import { WalletSendNotice } from '../../conversations/not-sent.tsx';
import { JsonEditor, NoteField, PanelFrame, RefusalNotice, TestStep } from './forms/frame.tsx';
import { KindFields } from './forms/kind-fields.tsx';
import { BranchList } from './forms/paths.tsx';
import { PATH_KINDS } from './graph.ts';
import { WorkflowMergeFields } from './merge-values.tsx';
import { stepIcon } from './steps.ts';
import type { Definition, Step } from './types.ts';
import type { Held } from './use-draft.ts';

export { NoteField, PanelFrame } from './forms/frame.tsx';

const textOf = (value: unknown): string => (typeof value === 'string' ? value : '');

const defaultEmailOf = (definition: Definition): string => {
  const senders = definition.settings['senders'];
  return typeof senders === 'object' && senders !== null ? textOf((senders as Record<string, unknown>)['email']) : '';
};
export { TriggerPanel } from './forms/trigger.tsx';

export interface StepPanelProps {
  step: Step;
  definition: Definition;
  workflowId: string;
  onChange: (step: Step, soon?: boolean) => void;
  onLeave: () => void;
  onDelete: () => void;
  onRemoveBranch: (branchId: string, change?: Record<string, unknown>, asked?: boolean) => void;
  onClose: () => void;
  refusal: Held | null;
  problem: string | null;
  warning: { message: string; note?: true } | null;
  readOnly: boolean;
  onInsertBefore?: (choiceId: string) => string | null;
  note?: { text: string | null; onSave: (text: string | null) => void };
}

export function StepPanel({ step, definition, workflowId, onChange, onLeave, onDelete, onRemoveBranch, onClose, refusal, problem, warning, readOnly, note, onInsertBefore }: StepPanelProps) {
  const { t } = useApp();
  const { accountScope } = useApi();
  const name = t(panelKindName(step));
  const set = (change: Record<string, unknown>, soon = true) => onChange({ ...step, ...change }, soon);
  return (
    <PanelFrame title={name} icon={stepIcon(step)} onClose={onClose} testId="step-panel">
      <WorkflowMergeFields definition={definition} stepId={step.id}>
        <div className="flex flex-col gap-3" onBlur={onLeave}>
          {refusal ? (
            <RefusalNotice
              refusal={refusal}
              finish="automation.panel.finish"
              words={(field) => step.kind === 'copy-contact' && field.path === 'toSubAccountId' && !step['toSubAccountId']
                ? t('automation.copyContact.chooseDestination')
                : null}
            />
          ) : null}
          {!refusal && problem ? <Notice tone="warning" title={t('automation.panel.problem')} description={problem} /> : null}
          {!refusal && !problem && warning ? <Notice title={t(warning.note ? 'automation.editor.noFallback' : 'automation.editor.warnings')} description={warning.message} data-testid="step-warning" /> : null}
          {!accountScope && step.kind === 'send' ? <WalletSendNotice sends={[{ channel: textOf(step['channel']) || 'sms', from: textOf(step['from']) || defaultEmailOf(definition) }]} /> : null}
          <Field label={t('automation.panel.name')}>{(id) => <Input id={id} value={step.name ?? ''} placeholder={name} readOnly={readOnly} onChange={(e) => onChange({ ...step, name: e.target.value }, true)} />}</Field>
          <StepPlace.Provider value={onInsertBefore ? { stepId: step.id, insertBefore: onInsertBefore } : null}>
            <KindFields step={step} definition={definition} set={set} readOnly={readOnly} onRemoveBranch={onRemoveBranch} />
          </StepPlace.Provider>
          {step.branches && step.branches.length > 0 && PATH_KINDS.includes(step.kind) && step.kind !== 'if-else' ? <BranchList step={step} onChange={onChange} onRemove={onRemoveBranch} readOnly={readOnly} /> : null}
          <SwitchRow label={t('automation.panel.switchedOff')} checked={step.disabled === true} disabled={readOnly} onChange={(on) => onChange({ ...step, disabled: on })} />
          <details data-testid="step-advanced">
            <summary className="cursor-pointer text-body text-text-secondary">{t('automation.panel.advanced')}</summary>
            <JsonEditor step={step} onChange={(s) => onChange(s)} readOnly={readOnly} />
          </details>
        </div>
      </WorkflowMergeFields>
      {note ? <NoteField key={note.text ?? ''} id={`note-${step.id}`} label={t('automation.notes.stepNote')} text={note.text} readOnly={readOnly} onSave={note.onSave} testId="step-note" /> : null}
      {!accountScope && <TestStep workflowId={workflowId} step={step} />}
      {!readOnly ? (
        <Button variant="danger" onClick={onDelete} className="self-start" data-testid="delete-step">
          <Icon icon={Trash2} size="sm" />
          {t('automation.panel.deleteStep')}
        </Button>
      ) : null}
    </PanelFrame>
  );
}

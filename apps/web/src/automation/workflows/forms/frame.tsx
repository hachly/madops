// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRowsStacked, Icon, Label, Notice, Textarea } from '@mados/ui';
import { FlaskConical, X } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../../api/api-context.tsx';
import { TOOL_TITLES } from '../../../api/tools.generated.ts';
import { ToolCallError, problemsSaid, type FieldProblem } from '../../../api/tools.ts';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey, Translate } from '../../../i18n/translator.ts';
import { pathWords } from '../../../shared/plain-key.ts';
import { contactKind } from '../../../records/kinds.ts';
import { RecordPicker } from '../../../shared/record-picker.tsx';
import type { Step } from '../types.ts';
import type { Held } from '../use-draft.ts';
import { Field } from './fields.tsx';

export function PanelFrame({
  title,
  icon,
  onClose,
  children,
  testId,
}: {
  title: string;
  icon: Parameters<typeof Icon>[0]['icon'];
  onClose: () => void;
  children: ReactNode;
  testId: string;
}) {
  const { t } = useApp();
  return (
    <aside className="flex w-96 shrink-0 flex-col border-s border-border bg-surface max-md:absolute max-md:inset-0 max-md:z-10 max-md:w-auto max-md:border-s-0" aria-label={title} data-testid={testId}>
      <div className="flex min-h-pane-header items-start gap-3 border-b border-border px-4 py-3">
        <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-md bg-chip text-text-secondary">
          <Icon icon={icon} size="sm" />
        </span>
        <h2 className="min-w-0 flex-1 truncate text-heading text-text" data-testid="panel-title">
          {title}
        </h2>
        <Button size="icon-sm" variant="ghost" aria-label={t('shell.close')} onClick={onClose}>
          <Icon icon={X} size="sm" />
        </Button>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-4">
        <FieldRowsStacked.Provider value={true}>{children}</FieldRowsStacked.Provider>
      </div>
    </aside>
  );
}

export type ProblemWords = (problem: FieldProblem, sent: Readonly<Record<string, unknown>>) => string | { label: string; message: string } | null;

function emptyWords(problem: FieldProblem, sent: Readonly<Record<string, unknown>>, t: Translate): { label: string; message: string } | null {
  const label = pathWords(problem.path);
  const key = problem.path.split('.').filter((part) => part !== '' && !/^\d+$/.test(part)).at(-1) ?? '';
  if (label === null) return null;
  const value = problem.path.split('.').reduce<unknown>((at, part) => (at !== null && typeof at === 'object' ? (at as Record<string, unknown>)[part] : undefined), sent);
  const empty = value === undefined || value === null || value === '' || (Array.isArray(value) && value.length === 0);
  const picked = /(Id|Ids)$/.test(key);
  if (!empty && !(picked && /valid id/i.test(problem.message))) return null;
  return { label, message: t(picked ? (empty ? 'automation.trigger.needs.choose' : 'automation.panel.needs.again') : 'automation.trigger.needs.fill') };
}

export function RefusalNotice({ refusal, finish, words }: { refusal: Held; finish: MessageKey; words?: ProblemWords }) {
  const { t } = useApp();
  const seen = new Set<string>();
  const lines = refusal.problems.flatMap((problem) => {
    if (seen.has(problem.path)) return [];
    seen.add(problem.path);
    const own = words?.(problem, refusal.sent) ?? emptyWords(problem, refusal.sent, t);
    if (typeof own === 'string') return [own];
    return [own ? `${own.label}: ${own.message}` : problemsSaid([problem])];
  });
  return <Notice tone={refusal.fresh ? 'info' : 'danger'} title={t(refusal.fresh ? finish : 'automation.panel.notSaved')} description={lines.join(' ')} data-testid="refusal" />;
}

export function JsonEditor({ step, onChange, readOnly }: { step: Step; onChange: (step: Step) => void; readOnly: boolean }) {
  const { t } = useApp();
  const shown = JSON.stringify(step, null, 2);
  const [value, setValue] = useState(shown);
  const [bad, setBad] = useState<string | null>(null);
  useEffect(() => setValue(shown), [shown]);
  return (
    <Field label={t('automation.panel.json')}>
      {(id) => (
        <>
          <Textarea
            id={id}
            rows={10}
            className="font-mono text-mono-small"
            value={value}
            readOnly={readOnly}
            onChange={(e) => setValue(e.target.value)}
            onBlur={() => {
              try {
                const parsed = JSON.parse(value) as Step;
                setBad(null);
                onChange({ ...parsed, id: step.id });
              } catch (error) {
                setBad((error as Error).message);
              }
            }}
          />
          {bad ? <p className="text-caption text-danger">{bad}</p> : null}
        </>
      )}
    </Field>
  );
}

interface HeldCall {
  tool: string;
  input: object;
}

function heldOf(output: unknown): HeldCall[] {
  const held = output !== null && typeof output === 'object' ? (output as { held?: unknown }).held : undefined;
  if (!Array.isArray(held)) return [];
  return held.flatMap((c: unknown) => {
    if (c === null || typeof c !== 'object') return [];
    const { tool, input } = c as { tool?: unknown; input?: unknown };
    return typeof tool === 'string' ? [{ tool, input: input !== null && typeof input === 'object' ? input : {} }] : [];
  });
}

function HeldCallCard({ call }: { call: HeldCall }) {
  const { t } = useApp();
  const api = useApi();
  const [state, setState] = useState<'waiting' | 'busy' | 'approved' | 'rejected'>('waiting');
  const [error, setError] = useState<string | null>(null);
  const approve = async () => {
    setState('busy');
    setError(null);
    try {
      await api.callNamed(call.tool, call.input);
      setState('approved');
    } catch (caught) {
      setError(caught instanceof ToolCallError ? caught.message : String(caught));
      setState('waiting');
    }
  };
  return (
    <div className="flex flex-col gap-2 rounded-md border border-border p-2" data-testid="test-step-held">
      <p className="text-body-medium text-text">{t('automation.panel.held.title', { tool: TOOL_TITLES[call.tool] ?? call.tool })}</p>
      <pre className="max-h-40 overflow-auto rounded-md bg-surface-subtle p-2 font-mono text-mono-small text-text">{JSON.stringify(call.input, null, 2)}</pre>
      {state === 'approved' || state === 'rejected' ? (
        <p className="text-caption text-text-secondary">{t(state === 'approved' ? 'automation.panel.held.approved' : 'automation.panel.held.rejected')}</p>
      ) : (
        <div className="flex flex-wrap gap-2">
          <Button size="sm" variant="primary" disabled={state === 'busy'} onClick={() => void approve()} data-testid="test-step-held-approve">
            {t('automation.panel.held.approve')}
          </Button>
          <Button size="sm" variant="secondary" disabled={state === 'busy'} onClick={() => setState('rejected')} data-testid="test-step-held-reject">
            {t('automation.panel.held.reject')}
          </Button>
        </div>
      )}
      {error ? <p className="text-caption text-danger">{error}</p> : null}
    </div>
  );
}

const SENDS: ReadonlySet<string> = new Set(['send', 'call', 'ai-call', 'voicemail-drop', 'interactive', 'comment-reply', 'invoice']);

function TestSays({ kind, contactId }: { kind: string; contactId: string | null }) {
  const { t } = useApp();
  const contact = useToolQuery('contacts.get', contactId && SENDS.has(kind) ? { id: contactId } : null).data;
  const name = contact ? contactKind.name(contact) || t('shared.record.unnamed') : null;
  if (SENDS.has(kind)) return <Notice tone="info" title={name ? t('automation.panel.testSimulatedTo', { name }) : t('automation.panel.testSimulated')} data-testid="test-step-says" />;
  if (kind === 'ai') return <Notice tone="warning" title={t('automation.panel.testAiReal')} data-testid="test-step-says" />;
  if (kind === 'webhook') return <Notice tone="info" title={t('automation.panel.testNoRequest')} data-testid="test-step-says" />;
  return null;
}

export function TestStep({ workflowId, step }: { workflowId: string; step: Step }) {
  const { t } = useApp();
  const api = useApi();
  const [contactId, setContactId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ output: unknown; error: string | null; printed?: string[] } | null>(null);
  const [runs, setRuns] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      setResult(await api.call('workflows.test.step', { workflowId, stepId: step.id, ...(contactId ? { recordId: contactId } : {}) }));
      setRuns((n) => n + 1);
    } catch (caught) {
      setError(caught instanceof ToolCallError ? caught.message : String(caught));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="flex flex-col gap-2 border-t border-border pt-3" data-testid="test-step">
      <Label>{t('automation.panel.testStep')}</Label>
      <RecordPicker kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('automation.test.contact')} clearable />
      <TestSays kind={step.kind} contactId={contactId} />
      <Button size="sm" variant="secondary" disabled={busy} onClick={() => void run()} className="self-start" data-testid="test-step-run">
        <Icon icon={FlaskConical} size="sm" />
        {t('automation.panel.testStepRun')}
      </Button>
      {error ? <Notice tone="danger" title={t('automation.panel.testFailed')} description={error} /> : null}
      {result ? (
        <pre className="max-h-60 overflow-auto rounded-md bg-surface-subtle p-2 font-mono text-mono-small text-text" data-testid="test-step-result">
          {JSON.stringify({ output: result.output, error: result.error, ...(result.printed?.length ? { printed: result.printed } : {}) }, null, 2)}
        </pre>
      ) : null}
      {result && heldOf(result.output).length > 0 ? (
        <div className="flex flex-col gap-2">
          <p className="text-caption text-text-secondary">{t('automation.panel.held.description')}</p>
          {heldOf(result.output).map((call, i) => (
            <HeldCallCard key={`${runs}-${i}`} call={call} />
          ))}
        </div>
      ) : null}
    </div>
  );
}

export function NoteField({ id, label, text, readOnly, onSave, testId, divided = true }: { id: string; label: string; text: string | null; readOnly: boolean; onSave: (text: string | null) => void; testId: string; divided?: boolean }) {
  const [value, setValue] = useState(text ?? '');
  return (
    <div className={divided ? 'flex flex-col gap-1 border-t border-border pt-3' : 'flex flex-col gap-1'}>
      <Label htmlFor={id}>{label}</Label>
      <Textarea
        id={id}
        rows={3}
        value={value}
        readOnly={readOnly}
        onChange={(e) => setValue(e.target.value)}
        onBlur={() => {
          const next = value.trim() === '' ? null : value;
          if (next !== text) onSave(next);
        }}
        data-testid={testId}
      />
    </div>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Label, Notice, Switch } from '@mados/ui';
import { FlaskConical, Play, Trash2, X } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { contactKind } from '../../records/kinds.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { ContactName, OutcomeBadge } from './history.tsx';
import { kindWords } from './steps.ts';
import type { Definition, TestRun, Workflow } from './types.ts';
import { TOOL_TITLES } from '../../api/tools.generated.ts';
import { plainKey } from '../../shared/plain-key.ts';

const errorOf = (caught: unknown) => (caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }));

const MOST = 10;

export function TestPanel({ workflow, definition, onClose }: { workflow: Workflow; definition: Definition; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const [contacts, setContacts] = useState<string[]>([]);
  const [real, setReal] = useState(false);
  const [skipWaits, setSkipWaits] = useState(true);
  const [runs, setRuns] = useState<TestRun[]>([]);
  const [errors, setErrors] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const running = runs.filter((r) => r.status === 'running');
    if (running.length === 0) return;
    const timer = window.setTimeout(() => {
      for (const run of running) {
        void api.call('workflows.test.get', { id: run.id }).then(
          (next) => setRuns((now) => now.map((r) => (r.id === next.id ? next : r))),
          (caught: unknown) => setErrors((now) => [...now, errorOf(caught).message]),
        );
      }
    }, 1000);
    return () => window.clearTimeout(timer);
  }, [api, runs]);

  const start = async () => {
    if (contacts.length === 0) return;
    setBusy(true);
    setErrors([]);
    setRuns([]);
    const started = await Promise.all(
      contacts.map((recordId) =>
        api.call('workflows.test.start', { workflowId: workflow.id, recordId, real, skipWaits }).then(
          (run) => ({ run, error: null }),
          (caught: unknown) => ({ run: null, error: errorOf(caught).message }),
        ),
      ),
    );
    setRuns(started.flatMap((s) => (s.run ? [s.run] : [])));
    setErrors(started.flatMap((s) => (s.error ? [s.error] : [])));
    setBusy(false);
  };

  const stepName = (stepId: string | null) => {
    const step = definition.steps.find((s) => s.id === stepId);
    return step ? step.name || t(kindWords(step)) : t('automation.step.other');
  };

  return (
    <aside className="flex w-96 shrink-0 flex-col border-s border-border bg-surface max-md:absolute max-md:inset-0 max-md:z-10 max-md:w-auto max-md:border-s-0" aria-label={t('automation.test.title')} data-testid="test-panel">
      <div className="flex h-pane-header items-center gap-2 border-b border-border px-4">
        <Icon icon={FlaskConical} size="sm" className="text-text-muted" />
        <h2 className="min-w-0 flex-1 truncate text-heading text-text">{t('automation.test.title')}</h2>
        <Button size="icon-sm" variant="ghost" aria-label={t('shell.close')} onClick={onClose}>
          <Icon icon={X} size="sm" />
        </Button>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-4">
        <RecordPicker
          kind={contactKind}
          value={null}
          onChange={(id) => (id && !contacts.includes(id) ? setContacts((now) => [...now, id].slice(0, MOST)) : undefined)}
          label={t('automation.editor.testContacts')}
          disabled={contacts.length >= MOST}
        />
        {contacts.length > 0 ? (
          <ul className="flex flex-col gap-1" data-testid="test-contacts">
            {contacts.map((id) => (
              <li key={id} className="flex items-center gap-2 rounded-sm border border-border px-2 py-1 text-body text-text">
                <span className="min-w-0 flex-1 truncate">
                  <ContactName id={id} />
                </span>
                <Button size="icon-sm" variant="ghost" aria-label={t('automation.editor.testRemoveContact')} onClick={() => setContacts((now) => now.filter((c) => c !== id))}>
                  <Icon icon={Trash2} size="xs" />
                </Button>
              </li>
            ))}
          </ul>
        ) : null}
        <div className="flex items-center justify-between gap-2">
          <Label htmlFor="test-real">{t('automation.test.real')}</Label>
          <Switch id="test-real" checked={real} onCheckedChange={setReal} />
        </div>
        <div className="flex items-center justify-between gap-2">
          <Label htmlFor="test-skip">{t('automation.test.skipWaits')}</Label>
          <Switch id="test-skip" checked={skipWaits} onCheckedChange={setSkipWaits} />
        </div>
        <Button variant="primary" disabled={contacts.length === 0 || busy} onClick={() => void start()} className="self-start" data-testid="test-start">
          <Icon icon={Play} size="sm" />
          {t('automation.test.start')}
        </Button>
        {errors.length > 0 ? <Notice tone="danger" title={t('automation.test.failed')} description={errors.join(' ')} /> : null}
        {runs.map((run) => (
          <section key={run.id} className="flex flex-col gap-2" data-testid="test-results">
            <p className="flex items-center gap-2 text-body-medium text-text">
              <span className="min-w-0 flex-1 truncate">
                <ContactName id={run.recordId} />
              </span>
              <span className="text-caption text-text-muted">{t(`automation.test.status.${run.status}` as MessageKey)}</span>
            </p>
            {run.steps.length === 0 ? <p className="text-body text-text-muted">{t('automation.test.noSteps')}</p> : null}
            <ol className="flex flex-col gap-2">
              {run.steps.map((s, i) => (
                <li key={`${s.stepId}-${i}`} className="flex flex-col gap-1 rounded-md border border-border p-2" data-testid="test-step-result">
                  <div className="flex items-center gap-2">
                    <span className="min-w-0 flex-1 truncate text-body-medium">{stepName(s.stepId)}</span>
                    <OutcomeBadge outcome={s.outcome} />
                  </div>
                  {s.reason ? <p className="text-caption text-text-secondary">{s.reason}</p> : null}
                  {s.sends.map((send, j) => (
                    <p key={j} className="text-caption text-text-secondary">
                      {t('automation.test.send', { channel: send.channel, to: send.to, body: send.body })}
                    </p>
                  ))}
                  {s.changes.map((change, j) => (
                    <p key={j} className="text-caption text-text-secondary">
                      {t('automation.test.change', { tool: TOOL_TITLES[change.tool] ?? plainKey(change.tool.split('.').at(-1) ?? change.tool) })}
                    </p>
                  ))}
                </li>
              ))}
            </ol>
          </section>
        ))}
      </div>
    </aside>
  );
}

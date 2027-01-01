// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, cn, Dialog, DialogContent, FieldRow, Input, Label, Notice } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { actionWords } from '../shared/actions.ts';
import { CreateFooter } from '../shared/create-dialog.tsx';
import type { AgentStatus, LiveAgent } from './types.ts';
import { type AgentType } from './search.ts';

export function FeatureOffNotice({ feature, subAccountId, className }: { feature: 'live-agents' | 'routines'; subAccountId: string; className?: string }) {
  const { t } = useApp();
  const settings = useToolQuery('ai.settings.get', {});
  if (settings.data?.features.find((f) => f.feature === feature)?.on !== false) return null;
  return (
    <Notice
      tone="warning"
      {...(className ? { className } : {})}
      title={t(feature === 'routines' ? 'ai.list.routinesOff' : 'ai.list.liveOff')}
      description={
        <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'ai' }} className="text-text-accent hover:underline">
          {t('ai.list.switchOn')}
        </Link>
      }
      data-testid={`${feature}-off`}
    />
  );
}

export function Field({ label, htmlFor, hint, error, children, className }: { label: ReactNode; htmlFor?: string; hint?: ReactNode; error?: string | null; children: ReactNode; className?: string }) {
  return (
    <div className={cn('flex min-w-0 flex-col gap-1', className)}>
      {htmlFor ? (
        <Label htmlFor={htmlFor} className="text-small-medium text-text-secondary">
          {label}
        </Label>
      ) : (
        <span className="text-small-medium text-text-secondary">{label}</span>
      )}
      {children}
      {hint ? <p className="text-small text-text-muted">{hint}</p> : null}
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

export interface CheckOption {
  id: string;
  label: ReactNode;
  hint?: ReactNode;
  disabled?: boolean;
}

export function CheckList({ options, value, onChange, idPrefix, empty, columns = false }: { options: readonly CheckOption[]; value: readonly string[]; onChange: (next: string[]) => void; idPrefix: string; empty?: ReactNode; columns?: boolean }) {
  if (options.length === 0) return <p className="text-body text-text-muted">{empty}</p>;
  return (
    <ul className={cn('flex flex-col gap-1', columns && 'sm:grid sm:grid-cols-2 sm:gap-x-4')}>
      {options.map((o) => {
        const id = `${idPrefix}-${o.id}`;
        const checked = value.includes(o.id);
        return (
          <li key={o.id} className="flex items-start gap-2 py-0.5">
            <Checkbox
              id={id}
              className="mt-0.5"
              checked={checked}
              disabled={o.disabled}
              onCheckedChange={(next) => onChange(next === true ? [...value.filter((v) => v !== o.id), o.id] : value.filter((v) => v !== o.id))}
            />
            <label htmlFor={id} className="flex min-w-0 flex-col">
              <span className="text-body text-text">{o.label}</span>
              {o.hint ? <span className="text-small text-text-muted">{o.hint}</span> : null}
            </label>
          </li>
        );
      })}
    </ul>
  );
}

export function SaveBar({ dirty, busy, onSave, onDiscard, testId }: { dirty: boolean; busy: boolean; onSave: () => void; onDiscard: () => void; testId: string }) {
  const { t } = useApp();
  if (!dirty && !busy) return null;
  return (
    <div className="flex flex-wrap items-center justify-end gap-2 border-t border-border px-4 py-2.5">
      {dirty ? <span className="me-auto text-small text-text-muted">{t('ai.unsaved')}</span> : null}
      <div className="flex items-center gap-2">
        <Button size="sm" variant="ghost" disabled={!dirty || busy} onClick={onDiscard}>
          {t('ai.discard')}
        </Button>
        <Button size="sm" variant="primary" disabled={!dirty || busy} onClick={onSave} data-testid={`${testId}-save`}>
          {t('ai.save')}
        </Button>
      </div>
    </div>
  );
}

export function Refusal({ error }: { error: ToolCallError | null }) {
  const { t } = useApp();
  if (!error) return null;
  return <Notice tone="danger" title={t('ai.refused')} description={error.message} />;
}

export function NameDialog({ open, title, label, initial, submit, onClose, onDone, testId }: { open: boolean; title: string; label: string; initial: string; submit: string; onClose: () => void; onDone: (name: string) => Promise<ToolCallError | null>; testId: string }) {
  const { t } = useApp();
  const [name, setName] = useState(initial);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setName(initial);
      setError(null);
    }
  }
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={title} closeLabel={t('shell.close')} data-testid={testId}>
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (!name.trim()) return;
            setBusy(true);
            void onDone(name.trim()).then((refused) => {
              setBusy(false);
              setError(refused);
              if (!refused) onClose();
            });
          }}
        >
          {error && !error.fieldMessage('name') ? <Refusal error={error} /> : null}
          <FieldRow label={label} htmlFor={`${testId}-name`} error={error?.fieldMessage('name') ?? null}>
            <Input id={`${testId}-name`} autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <CreateFooter onCancel={onClose} action={submit} disabled={!name.trim()} busy={busy} testId={`${testId}-submit`} />
        </form>
      </DialogContent>
    </Dialog>
  );
}

const STATUS_TONE: Record<AgentStatus, 'neutral' | 'success' | 'warning'> = { draft: 'neutral', live: 'success', unpublished: 'warning' };

export function AgentStatusBadge({ agent }: { agent: Pick<LiveAgent, 'status' | 'liveVersion'> }) {
  const { t } = useApp();
  return (
    <Badge tone={STATUS_TONE[agent.status]} data-testid="agent-status">
      {agent.status === 'live' && agent.liveVersion !== null ? t('ai.agent.status.liveVersion', { version: agent.liveVersion }) : t(`ai.agent.status.${agent.status}` as MessageKey)}
    </Badge>
  );
}

export function agentType(agent: Pick<LiveAgent, 'voice'>): AgentType {
  return agent.voice?.on ? 'voice' : 'conversation';
}

export const toolWords = actionWords;

export function Chip({ children }: { children: ReactNode }) {
  return <span className="inline-flex items-center rounded-full bg-chip px-2 py-0.5 text-small text-text-secondary">{children}</span>;
}

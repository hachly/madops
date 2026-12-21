// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Icon } from '@mados/ui';
import { BookOpen, Clock, FileText, History, ListOrdered, MessagesSquare, PhoneCall, Plus, Reply, ScrollText, Send, ShieldCheck, SlidersHorizontal, Target, UserRound, Wallet, Zap, type LucideIcon } from 'lucide-react';
import { useRouterState } from '@tanstack/react-router';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { ReadCache, useApi } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { SaveBar } from '../common.tsx';
import type { LiveAgent } from '../types.ts';

export interface SectionState<T> {
  draft: T;
  setDraft: (next: T) => void;
  dirty: boolean;
  busy: boolean;
  error: ToolCallError | null;
  problem: (path: string) => string | null;
  save: () => Promise<void>;
  discard: () => void;
}

export const AGENT_READS = ['live-ai-agents.get', 'live-ai-agents.list', 'live-ai-agents.versions.list'] as const;

type SectionTool = 'live-ai-agents.update' | 'live-ai-agents.channels.set' | 'live-ai-agents.voice.set';
type SectionInput<N extends SectionTool> = Omit<ToolInput<N>, 'id'>;

export function useSection<T>(agent: LiveAgent, pick: (a: LiveAgent) => T, toInput: (draft: T) => SectionInput<'live-ai-agents.update'>): SectionState<T>;
export function useSection<T, N extends SectionTool>(agent: LiveAgent, pick: (a: LiveAgent) => T, toInput: (draft: T) => SectionInput<N>, tool: N): SectionState<T>;
export function useSection<T>(agent: LiveAgent, pick: (a: LiveAgent) => T, toInput: (draft: T) => object, tool: SectionTool = 'live-ai-agents.update'): SectionState<T> {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const saved = pick(agent);
  const savedKey = JSON.stringify(saved);
  const [draft, setDraft] = useState<T>(saved);
  const [seen, setSeen] = useState(savedKey);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  if (seen !== savedKey) {
    setSeen(savedKey);
    setDraft(saved);
    setError(null);
  }
  const save = async () => {
    setBusy(true);
    setError(null);
    const answer = await act({
      tool,
      input: { id: agent.id, ...toInput(draft) },
      done: () => t('ai.agent.saved', { name: agent.name }),
      refresh: AGENT_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (answer) api.cache.set(ReadCache.key('live-ai-agents.get', { id: agent.id }), answer);
    setBusy(false);
  };
  return {
    draft,
    setDraft,
    dirty: JSON.stringify(draft) !== savedKey,
    busy,
    error,
    problem: (path) => error?.fieldMessage(path) ?? null,
    save,
    discard: () => {
      setDraft(saved);
      setError(null);
    },
  };
}

const ICONS: Record<string, LucideIcon> = {
  instructions: FileText,
  actions: Zap,
  knowledge: BookOpen,
  goals: Target,
  flow: ListOrdered,
  handoff: UserRound,
  'call-settings': PhoneCall,
  notices: ShieldCheck,
  advanced: SlidersHorizontal,
  channels: MessagesSquare,
  'reach-out': Send,
  replies: Reply,
  hours: Clock,
  spending: Wallet,
  versions: History,
  log: ScrollText,
  voice: PhoneCall,
};

export function CardIcon({ id }: { id: string }) {
  const icon = ICONS[id];
  return icon ? <Icon icon={icon} className="shrink-0 text-text-muted" /> : null;
}

export function SectionCard<T>({ id, title, description, summary, state, children, actions, fixed = false, invite = null }: { id: string; title: string; description?: ReactNode; summary?: string | null; state?: SectionState<T>; children: ReactNode; actions?: ReactNode; fixed?: boolean; invite?: { action: string } | null }) {
  const { t } = useApp();
  const [open, setOpen] = useState(fixed || summary === null);
  const target = useRouterState({ select: (s) => s.location.hash }) === id;
  const ref = useRef<HTMLElement>(null);
  const [jumping, setJumping] = useState(false);
  useEffect(() => {
    if (!target) return;
    setOpen(true);
    setJumping(true);
  }, [target]);
  useEffect(() => {
    const section = ref.current;
    if (!jumping || !section) return;
    setJumping(false);
    section.scrollIntoView({ block: 'start' });
    const first = section.querySelector<HTMLElement>(`#${id}-body :is(input, select, textarea, button, [tabindex]):not([disabled], [tabindex="-1"])`);
    (first ?? section).focus({ preventScroll: true });
  }, [jumping, id]);
  const shown = open || state?.dirty === true || state?.error != null;
  const line = summary ?? description;
  const body = shown || invite !== null || Boolean(line);
  return (
    <section ref={ref} id={id} tabIndex={-1} className="flex min-w-0 scroll-mt-4 flex-col rounded-lg border border-border bg-surface" data-testid={`section-${id}`} data-open={shown}>
      <header className={cn('flex min-h-12 items-center gap-3 px-4 pt-3', !body && 'pb-3')}>
        <CardIcon id={id} />
        <h2 className="min-w-0 flex-1 truncate text-heading text-text">{title}</h2>
        {shown ? actions : null}
        {fixed ? null : (
          <Button size="sm" variant="ghost" aria-expanded={shown} {...(body ? { 'aria-controls': `${id}-body` } : {})} onClick={() => setOpen(!shown)} disabled={shown && state?.dirty === true} data-testid={`section-${id}-fold`}>
            {shown ? t('ai.agent.fold.done') : t('ai.agent.fold.edit')}
          </Button>
        )}
      </header>
      {shown ? (
        <>
          <div id={`${id}-body`} className="flex flex-col gap-4 px-4 pt-2 pb-4">
            {state?.error ? (
              <p className="text-small text-danger" role="alert">
                {state.error.message}
              </p>
            ) : null}
            {children}
          </div>
          {state ? <SaveBar dirty={state.dirty} busy={state.busy} onSave={() => void state.save()} onDiscard={state.discard} testId={`section-${id}`} /> : null}
        </>
      ) : invite ? (
        <div id={`${id}-body`} className="flex items-center ps-11 pe-4 pb-4">
          <Button size="sm" variant="secondary" className="shrink-0" onClick={() => setOpen(true)} data-testid={`section-${id}-invite`}>
            <Icon icon={Plus} size="sm" />
            {invite.action}
          </Button>
        </div>
      ) : line ? (
        <button type="button" id={`${id}-body`} className="block w-full truncate ps-11 pe-4 pb-4 text-start text-body text-text-secondary hover:text-text" onClick={() => setOpen(true)} data-testid={`section-${id}-summary`}>
          {line}
        </button>
      ) : null}
    </section>
  );
}

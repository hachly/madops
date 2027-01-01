// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Icon } from '@mados/ui';
import { Clock, FileText, History, ListChecks, ListOrdered, MessagesSquare, PhoneCall, Plug, Plus, Reply, ScrollText, Send, ShieldCheck, SlidersHorizontal, Target, Wallet, Zap, type LucideIcon } from 'lucide-react';
import { useRouterState } from '@tanstack/react-router';
import { useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { ReadCache, useApi } from '../../api/api-context.tsx';
import type { ToolInput, ToolName, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { SaveBar } from '../common.tsx';
import type { LiveAgent } from '../types.ts';
import { useBuilder } from './drafts.ts';

export interface SectionState<T> {
  draft: T;
  setDraft: (next: T) => void;
  dirty: boolean;
  busy: boolean;
  error: ToolCallError | null;
  problem: (path: string) => string | null;
  save: () => void;
  discard: () => void;
}

export const AGENT_READS = ['live-ai-agents.get', 'live-ai-agents.list', 'live-ai-agents.versions.list'] as const;
export const VOICE_READS = [...AGENT_READS, 'live-ai-agents.voices.list'] as const;

interface Change<N extends ToolName> {
  tool: N;
  input: ToolInput<N>;
  done: string;
  refresh: readonly string[];
  read: string;
}

export function useDraft<T, N extends ToolName>(id: string, saved: T, change: (draft: T) => Change<N>): SectionState<T> {
  const { drafts } = useBuilder();
  const api = useApi();
  const act = useAct();
  const held = useSyncExternalStore(drafts.subscribe, () => drafts.get(id));
  const setDraft = (draft: T) => {
    if (!held?.saving && JSON.stringify(draft) === JSON.stringify(saved)) return drafts.drop(id);
    drafts.hold(id, draft, async (quiet) => {
      const { tool, input, done, refresh, read } = change(draft);
      let refused: ToolCallError | null = null;
      const answer: ToolOutput<N> | null = await act({
        tool,
        input,
        done: () => done,
        refresh,
        ...(quiet ? { onDone: () => undefined } : {}),
        onError: (error) => {
          refused = error;
          return true;
        },
      });
      if (answer) api.cache.set(read, answer);
      return refused;
    });
  };
  return {
    draft: held ? (held.draft as T) : saved,
    setDraft,
    dirty: held !== undefined,
    busy: held?.saving != null,
    error: held?.error ?? null,
    problem: (path) => held?.error?.fieldMessage(path) ?? null,
    save: () => void drafts.save(id),
    discard: () => drafts.drop(id),
  };
}

type SectionTool = 'live-ai-agents.update' | 'live-ai-agents.channels.set' | 'live-ai-agents.voice.set';
type SectionInput<N extends SectionTool> = Omit<ToolInput<N>, 'id'>;

export function useSection<T>(agent: LiveAgent, id: string, pick: (a: LiveAgent) => T, toInput: (draft: T) => SectionInput<'live-ai-agents.update'>): SectionState<T>;
export function useSection<T, N extends SectionTool>(agent: LiveAgent, id: string, pick: (a: LiveAgent) => T, toInput: (draft: T) => SectionInput<N>, tool: N): SectionState<T>;
export function useSection<T>(agent: LiveAgent, id: string, pick: (a: LiveAgent) => T, toInput: (draft: T) => object, tool: SectionTool = 'live-ai-agents.update'): SectionState<T> {
  const { t } = useApp();
  return useDraft(id, pick(agent), (draft) => ({
    tool,
    input: { id: agent.id, ...toInput(draft) },
    done: t('ai.agent.saved', { name: agent.name }),
    refresh: AGENT_READS,
    read: ReadCache.key('live-ai-agents.get', { id: agent.id }),
  }));
}

const ICONS: Record<string, LucideIcon> = {
  instructions: FileText,
  actions: Zap,
  'after-call': ListChecks,
  servers: Plug,
  goals: Target,
  flow: ListOrdered,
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

const OPEN_TO_READERS = ['reach-out', 'versions', 'log'];

const intoView = (alert: HTMLElement | null) => alert?.scrollIntoView({ block: 'nearest' });

export function SectionError({ error }: { error: ToolCallError | null | undefined }) {
  if (!error) return null;
  return (
    <p ref={intoView} className="text-small text-danger" role="alert">
      {error.message}
    </p>
  );
}

export const LOCKED = '[&:disabled_button]:pointer-events-none [&:disabled_[role=combobox]]:opacity-100 [&:disabled_input]:opacity-100 [&:disabled_textarea]:opacity-100';

export function SectionCard<T>({ id, title, description, summary, state, children, actions, fixed = false, invite = null }: { id: string; title: string; description?: ReactNode; summary?: string | null; state?: SectionState<T>; children: ReactNode; actions?: ReactNode; fixed?: boolean; invite?: { action: string } | null }) {
  const { t } = useApp();
  const locked = useBuilder().readOnly && !OPEN_TO_READERS.includes(id);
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
  const offer = locked ? null : invite;
  const body = shown || offer !== null || Boolean(line);
  return (
    <section ref={ref} id={id} tabIndex={-1} className="flex min-w-0 scroll-mt-4 flex-col rounded-lg border border-border bg-surface" data-testid={`section-${id}`} data-open={shown}>
      <header className={cn('flex min-h-12 items-center gap-3 px-4 pt-3', !body && 'pb-3')}>
        <CardIcon id={id} />
        <h2 className="min-w-0 flex-1 truncate text-heading text-text">{title}</h2>
        {shown && !locked ? actions : null}
        {fixed ? null : (
          <Button size="sm" variant="ghost" aria-expanded={shown} {...(body ? { 'aria-controls': `${id}-body` } : {})} onClick={() => setOpen(!shown)} disabled={shown && state?.dirty === true} data-testid={`section-${id}-fold`}>
            {t(shown ? 'ai.agent.fold.done' : locked ? 'ai.agent.fold.view' : 'ai.agent.fold.edit')}
          </Button>
        )}
      </header>
      {shown ? (
        <>
          <fieldset id={`${id}-body`} disabled={locked} className={cn('flex min-w-0 flex-col gap-4 px-4 pt-2 pb-4', LOCKED)}>
            <SectionError error={state?.error} />
            {children}
          </fieldset>
          {state ? <SaveBar dirty={state.dirty} busy={state.busy} onSave={state.save} onDiscard={state.discard} testId={`section-${id}`} /> : null}
        </>
      ) : offer ? (
        <div id={`${id}-body`} className="flex items-center ps-11 pe-4 pb-4">
          <Button size="sm" variant="secondary" className="shrink-0" onClick={() => setOpen(true)} data-testid={`section-${id}-invite`}>
            <Icon icon={Plus} size="sm" />
            {offer.action}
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

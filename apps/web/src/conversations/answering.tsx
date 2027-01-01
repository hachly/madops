// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import { Sparkles } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useConversationChange } from './change.ts';

const CONTROLS = ['conversations.takeover', 'conversations.handback'] as const;

const OFF: Readonly<Record<string, MessageKey>> = {
  person: 'conversations.answering.person',
  'switched-off': 'conversations.answering.switchedOff',
  hours: 'conversations.answering.hours',
  'contact-off': 'conversations.answering.contactOff',
  'opted-out': 'conversations.answering.optedOut',
  cap: 'conversations.answering.cap',
  wallet: 'conversations.answering.wallet',
  comment: 'conversations.answering.comment',
  busy: 'conversations.answering.busy',
};

export function Answering({ conversationId }: { conversationId: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const run = useConversationChange();
  const { allowed } = useAllowed(CONTROLS);
  const [busy, setBusy] = useState(false);
  const now = useToolQuery('live-ai-agents.answering.get', { conversationId });
  const agent = now.data?.agent?.name;
  const backAt = now.data?.backAt;
  useEffect(() => {
    if (!backAt) return;
    const timer = window.setTimeout(() => api.cache.invalidate('live-ai-agents.answering.get'), Math.max(0, Date.parse(backAt) - Date.now()) + 1000);
    return () => window.clearTimeout(timer);
  }, [api, backAt]);
  const off = OFF[now.data?.why ?? ''];
  if (!agent || (!now.data?.answering && !off)) return null;
  const clock = (at: string) => (new Date(at).toDateString() === new Date().toDateString() ? format.time(new Date(at)) : format.when(new Date(at)));
  const since = now.data?.waitingSince;
  const person = now.data?.person;
  const who = person ? t('conversations.answering.named', { name: person }) : t(off ?? 'conversations.answering.on', { agent });
  const said = since && !off ? t('conversations.answering.waiting', { time: clock(since) }) : backAt ? t('conversations.answering.until', { who, agent, time: clock(backAt) }) : who;
  const controls = CONTROLS.filter((c) => allowed?.has(c) && (c === 'conversations.takeover' ? now.data?.answering || backAt || now.data?.why === 'comment' : ['person', 'contact-off'].includes(now.data?.why ?? '')));
  const change = async (control: (typeof CONTROLS)[number]) => {
    setBusy(true);
    try {
      await run(control, { id: conversationId }, t(control === 'conversations.takeover' ? 'conversations.answering.taken' : 'conversations.answering.back', { agent }));
      api.cache.invalidate('live-ai-agents.answering.get');
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="flex min-h-9 shrink-0 items-center gap-2 border-t border-border px-3 py-1 text-small text-text-secondary md:px-6" data-testid="answering" data-why={now.data?.why ?? 'answering'}>
      <Icon icon={Sparkles} size="xs" className={off ? 'shrink-0 text-text-muted' : 'shrink-0 text-text-accent'} />
      <span className="min-w-0 flex-1">{said}</span>
      {controls.map((control) => (
        <Button key={control} size="sm" variant="ghost" className="shrink-0 text-text-accent" disabled={busy} onClick={() => void change(control)} data-testid={control === 'conversations.takeover' ? 'answering-take' : 'answering-give'}>
          {t(control === 'conversations.takeover' ? 'conversations.answering.take' : 'conversations.answering.give', { agent })}
        </Button>
      ))}
    </div>
  );
}

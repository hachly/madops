// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Play } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { errorOf, useAct } from '../../money/common.tsx';
import { useToast } from '../../shell/toasts.tsx';
import type { LiveAgent } from '../types.ts';
import { AGENT_READS } from './section.tsx';

type Catalogue = ToolOutput<'live-ai-agents.voices.list'>['catalogue'];
type Mode = Catalogue['modes'][number];
type Picker = Mode['pickers'][number];
type Option = Picker['options'][number];
type AnyOption = Option | NonNullable<Option['pickers']>[number]['options'][number];
type AnyPicker = { id: string; name: string; note: string | null; options: readonly AnyOption[] };
type Set = Option['set'];

export function Choice({ label, id, width, children }: { label: string; id: string; width: string; children: ReactNode }) {
  return (
    <div className={`flex flex-col gap-1.5 ${width}`}>
      <label htmlFor={id} className="text-body text-text-secondary">
        {label}
      </label>
      {children}
    </div>
  );
}

type Now = Record<keyof Set, string>;

function current(agent: LiveAgent, catalogue: Catalogue): Now {
  const d = catalogue.defaults;
  const standard = catalogue.modes.find((m) => m.id === 'standard');
  const language = agent.voice?.languages[0] ?? '';
  const runs = (picker: string, key: 'engine' | 'hearing', value: string) => {
    const option = standard?.pickers.find((p) => p.id === picker)?.options.find((o) => o.set[key] === value);
    if (option?.fallsBack !== true) return true;
    return option.available && (option.languages === undefined || !language || option.languages.includes(language));
  };
  const engine = agent.voice?.engine ?? d.engine;
  const hearing = agent.voice?.hearing ?? d.hearing;
  return {
    engine: runs('voice-model', 'engine', engine) ? engine : d.engine,
    hearing: runs('listening', 'hearing', hearing) ? hearing : d.hearing,
    brain: agent.voice?.brain ?? d.brain,
    voiceId: agent.voice?.voiceId ?? '',
    elevenVoiceId: agent.voice?.elevenVoiceId ?? d.elevenVoiceId ?? '',
  };
}

const picked = (option: { set: Set }, now: Now) => (Object.keys(option.set) as (keyof Set)[]).every((k) => option.set[k] === now[k]);

export function VoiceChoices({ agent }: { agent: LiveAgent }) {
  const { t, format } = useApp();
  const act = useAct();
  const api = useApi();
  const toast = useToast();
  const voices = useToolQuery('live-ai-agents.voices.list', {});
  const [sampling, setSampling] = useState(false);
  const calls = agent.voice?.on === true;
  const catalogue = voices.data?.catalogue;
  const set = (input: Set, done: string) => void act({ tool: 'live-ai-agents.voice.set', input: { id: agent.id, ...input }, done: () => done, refresh: AGENT_READS });
  const language = agent.voice?.languages[0] ?? '';
  const playSample = async (voiceId: string) => {
    setSampling(true);
    try {
      const data = await api.call('live-ai-agents.voices.sample', { voiceId, language: language || 'en-US' });
      const url = URL.createObjectURL(new Blob([Uint8Array.from(atob(data.base64), (c) => c.charCodeAt(0))], { type: data.contentType }));
      const audio = new Audio(url);
      audio.onended = () => URL.revokeObjectURL(url);
      await audio.play();
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
    setSampling(false);
  };
  if (!catalogue) {
    return (
      <Choice label={t('ai.builder.mode')} id="choice-mode" width="w-64">
        <Select value="" disabled>
          <SelectTrigger id="choice-mode" data-testid="choice-mode">
            <SelectValue {...(calls ? { placeholder: t('ai.builder.modeLoading') } : {})} />
          </SelectTrigger>
          <SelectContent />
        </Select>
      </Choice>
    );
  }
  const now = current(agent, catalogue);
  const mode = catalogue.modes.find((m) => m.engines.some((e) => e === now.engine));
  const picker = (p: AnyPicker, depth: number): ReactNode[] => {
    const id = `choice-${p.id}-${depth}`;
    if (p.options.length === 0) {
      return [
        <Choice key={id} label={p.name} id={id} width="w-44">
          <p id={id} className="flex h-control items-center text-body text-text" data-testid={id}>
            {p.note}
          </p>
        </Choice>,
      ];
    }
    const options = p.options.filter((o) => o.languages === undefined || !language || o.languages.includes(language) || picked(o, now));
    const chosen = p.options.find((o) => picked(o, now));
    const voice = chosen?.sample === true && !/^ka(-|$)/i.test(language) ? chosen.set.voiceId : undefined;
    return [
      <Choice key={id} label={p.name} id={id} width={voice !== undefined ? 'w-52' : 'w-44'}>
        <div className="flex items-center gap-1.5">
          <Select value={chosen?.id ?? ''} disabled={!calls} onValueChange={(next) => {
            const option = p.options.find((o) => o.id === next);
            if (option?.available) set(option.set, t('ai.builder.savedVoiceChoice', { name: option.name }));
          }}>
            <SelectTrigger id={id} className="min-w-0 flex-1" data-testid={id}>
              <SelectValue {...(calls ? { placeholder: t('ai.builder.pick') } : {})}>{chosen?.name}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {options.map((o) => (
                <SelectItem key={o.id} value={o.id} disabled={!o.available} className="h-auto py-1.5" data-testid={`${id}-${o.id}`}>
                  <span className="flex flex-col">
                    <span className="flex items-center gap-1.5">
                      {o.name}
                      {o.recommended ? <Badge tone="accent">{t('ai.builder.recommended')}</Badge> : null}
                    </span>
                    {o.description || o.reason ? <span className="text-caption text-text-secondary">{o.available ? o.description : o.reason}</span> : null}
                  </span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {voice !== undefined ? (
            <Button size="icon" variant="secondary" aria-label={t('ai.agent.test.call.sample')} disabled={!calls || sampling} onClick={() => void playSample(voice)} data-testid={`${id}-sample`}>
              <Icon icon={Play} size="sm" />
            </Button>
          ) : null}
        </div>
      </Choice>,
      ...(chosen !== undefined && 'pickers' in chosen ? (chosen.pickers ?? []) : []).flatMap((next) => picker(next, depth + 1)),
    ];
  };
  return (
    <>
      <Choice label={t('ai.builder.mode')} id="choice-mode" width="w-48">
        <Select value={mode?.id ?? ''} disabled={!calls} onValueChange={(next) => {
          const m = catalogue.modes.find((x) => x.id === next);
          if (m && m.id !== mode?.id) set(m.set, t('ai.builder.savedVoiceChoice', { name: m.name }));
        }}>
          <SelectTrigger id="choice-mode" data-testid="choice-mode">
            <SelectValue {...(calls ? { placeholder: t('ai.builder.pick') } : {})}>{mode?.name}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            {catalogue.modes.map((m) => (
              <SelectItem key={m.id} value={m.id} disabled={!m.available} className="h-auto py-1.5" data-testid={`choice-mode-${m.id}`}>
                <span className="flex flex-col">
                  <span className="flex items-center gap-1.5">
                    {m.name}
                    {m.tag ? <Badge tone="accent">{m.tag}</Badge> : null}
                  </span>
                  <span className="text-caption text-text-secondary">
                    {m.description}
                    {m.price ? ` ${t('ai.builder.perMinute', { price: format.micros(m.price.amountMicros, m.price.currency) })}` : ''}
                  </span>
                </span>
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Choice>
      {calls && mode ? mode.pickers.flatMap((p) => picker(p, 0)) : null}
    </>
  );
}

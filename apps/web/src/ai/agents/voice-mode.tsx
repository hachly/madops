// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Combobox, Icon, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Play } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { errorOf, useAct } from '../../money/common.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { SEARCH_FROM } from '../model-select.tsx';
import type { LiveAgent } from '../types.ts';
import { changesOf, chosenOf, isPicked, languageName, minutePrice, modeOf, partsOf, pickedIn, pickersNow, picksModel, setupOf, speaks, speaksAll, unlisted, withParts, type Catalogue, type Chosen, type Parts, type VoiceOption, type VoicePicker } from './catalogue.ts';
import { VOICE_READS } from './section.tsx';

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

export function useVoiceCatalogue(agentId: string, tried: Chosen | null = null): Catalogue | undefined {
  const saved = useToolQuery('live-ai-agents.voices.list', { id: agentId }).data?.catalogue;
  return useToolQuery('live-ai-agents.voices.list', { id: agentId, ...(tried && saved ? partsOf(saved, tried) : {}) }).data?.catalogue ?? saved;
}

function OptionLine({ option, tag }: { option: VoiceOption; tag?: string | null | undefined }) {
  const { t, format } = useApp();
  const price = option.price ? t('ai.builder.perMinuteShort', { price: minutePrice(format, option.price) }) : null;
  const line = option.available ? option.description : option.reason;
  return (
    <span className={`flex flex-col ${line ? 'w-80 max-w-full' : ''}`}>
      <span className={`flex flex-wrap items-center gap-x-1.5 ${option.available ? '' : 'text-text-muted'}`}>
        {option.name}
        {option.recommended ? <Badge tone="accent">{t('ai.builder.recommended')}</Badge> : null}
        {tag && tag !== option.name ? <Badge tone="accent">{tag}</Badge> : null}
        {option.available && price ? <span className="ms-auto ps-4 text-caption whitespace-nowrap text-text-secondary">{price}</span> : null}
      </span>
      {line ? <span className="whitespace-normal text-caption text-text-secondary">{line}</span> : null}
    </span>
  );
}

export function VoicePickers({ catalogue, now, language, others, disabled = false, stacked = false, onSet }: { catalogue: Catalogue; now: Chosen; language: string; others: readonly string[]; disabled?: boolean; stacked?: boolean; onSet: (set: Parts, name: string) => void }) {
  const { t, format } = useApp();
  const mode = modeOf(catalogue, now.engine);
  const spoken = [language, ...others];
  const limited = <O extends VoiceOption>(o: O): O => (!o.available || speaksAll(o, spoken) ? o : { ...o, available: false, reason: t(others.length ? 'ai.builder.oneLanguage' : 'ai.builder.notSpoken', { languages: format.list(spoken.map((l) => languageName(l, format.dateLocale))) }) });
  const ids = stacked ? 'test' : 'choice';
  const placeholder = disabled ? {} : { placeholder: t('ai.builder.pick') };
  const picker = (p: VoicePicker) => {
    const id = `${ids}-${p.id}`;
    if (p.options.length === 0) {
      return (
        <Choice key={p.id} label={p.name} id={id} width={stacked ? 'w-full' : 'w-40'}>
          <p id={id} className="flex h-control items-center text-body text-text" data-testid={id}>
            {p.note}
          </p>
        </Choice>
      );
    }
    const saved = unlisted(p, now);
    const chosen = pickedIn(p, now) ?? saved;
    const options = [...(saved ? [saved] : []), ...p.options.filter((o) => speaks(o, language) || isPicked(o, now)).map(limited)];
    const voice = chosen?.sample === true ? chosen.set.voiceId : undefined;
    const pick = (next: string | null) => {
      const option = p.options.find((o) => o.id === next);
      if (option?.available) onSet(option.set, p.id === 'thinking' ? t('ai.level.thinking', { level: option.name }) : option.name);
    };
    return (
      <Choice key={p.id} label={p.name} id={id} width={stacked ? 'w-full' : p.id === 'thinking' ? 'w-32' : voice !== undefined || picksModel(p) ? 'w-52' : 'w-44'}>
        <div className="flex items-center gap-1.5">
          {p.id === 'voice' && options.length >= SEARCH_FROM ? (
            <Combobox
              id={id}
              testId={id}
              className="flex-1"
              disabled={disabled}
              value={chosen?.id ?? null}
              onValueChange={pick}
              options={options.map((o) => ({ id: o.id, label: o.name, ...(o.description ? { hint: o.description, keywords: [o.description, ...o.description.split(/[\s,]+/)] } : {}) }))}
              text={{ label: p.name, placeholder: t('ai.builder.pick'), search: t('ai.voice.search'), empty: t('ai.voice.none') }}
            />
          ) : (
            <Select value={chosen?.id ?? ''} disabled={disabled} onValueChange={pick}>
              <SelectTrigger id={id} className="min-w-0 flex-1" data-testid={id}>
                <SelectValue {...placeholder}>{chosen?.name}</SelectValue>
              </SelectTrigger>
              <SelectContent>
                {options.map((o) => (
                  <SelectItem key={o.id} value={o.id} disabled={!o.available} className="h-auto py-1.5 data-disabled:opacity-100" data-testid={`${id}-${o.id}`}>
                    <OptionLine option={o} />
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )}
          {voice !== undefined ? <VoiceSample voiceId={voice} engine={chosen?.set.engine} language={language} testId={`${id}-sample`} /> : null}
        </div>
        {chosen && !chosen.available ? <p className="text-small text-text-secondary" data-testid={`${id}-reason`}>{chosen.reason}</p> : null}
      </Choice>
    );
  };
  return (
    <>
      <Choice label={t('ai.builder.mode')} id={`${ids}-mode`} width={stacked ? 'w-full' : 'w-48'}>
        <Select value={mode?.id ?? ''} disabled={disabled} onValueChange={(next) => {
          const m = catalogue.modes.find((x) => x.id === next);
          if (m && m.id !== mode?.id) onSet(m.set, m.name);
        }}>
          <SelectTrigger id={`${ids}-mode`} data-testid={`${ids}-mode`}>
            <SelectValue {...placeholder}>{mode?.name}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            {catalogue.modes.map(limited).map((m) => (
              <SelectItem key={m.id} value={m.id} disabled={!m.available} className="h-auto py-1.5 data-disabled:opacity-100" data-testid={`${ids}-mode-${m.id}`}>
                <OptionLine option={m} tag={m.tag} />
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Choice>
      {disabled ? null : pickersNow(catalogue, now).map(picker)}
    </>
  );
}

function VoiceSample({ voiceId, engine, language, testId }: { voiceId: string; engine: string | undefined; language: string; testId: string }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [sampling, setSampling] = useState(false);
  const play = async () => {
    setSampling(true);
    try {
      const data = await api.call('live-ai-agents.voices.sample', { voiceId, engine, language: language || 'en-US' });
      const url = URL.createObjectURL(new Blob([Uint8Array.from(atob(data.base64), (c) => c.charCodeAt(0))], { type: data.contentType }));
      const audio = new Audio(url);
      audio.onended = () => URL.revokeObjectURL(url);
      await audio.play();
    } catch (caught) {
      const error = errorOf(caught);
      toast({ message: error.message, tone: 'danger', reason: error.body.reason });
    }
    setSampling(false);
  };
  return (
    <Button size="icon" variant="secondary" aria-label={t('ai.agent.test.call.sample')} disabled={sampling} onClick={() => void play()} data-testid={testId}>
      <Icon icon={Play} size="sm" />
    </Button>
  );
}

export function VoiceChoices({ agent }: { agent: LiveAgent }) {
  const { t, format } = useApp();
  const act = useAct();
  const catalogue = useVoiceCatalogue(agent.id);
  const calls = agent.voice?.on === true;
  const language = agent.voice?.languages[0] ?? '';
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
  const now = chosenOf(agent.voice, catalogue);
  const { price } = setupOf(catalogue, now);
  const save = (set: Parts, name: string) => {
    const changes = changesOf(partsOf(catalogue, now), partsOf(catalogue, withParts(catalogue, language, now, set)));
    void act({ tool: 'live-ai-agents.voice.set', input: { id: agent.id, ...set, ...changes }, done: () => t('ai.builder.savedVoiceChoice', { name }), refresh: VOICE_READS });
  };
  return (
    <>
      <VoicePickers
        catalogue={catalogue}
        now={now}
        language={language}
        others={agent.voice?.otherLanguages ?? []}
        disabled={!calls}
        onSet={save}
      />
      {calls && price ? (
        <Choice label={t('ai.builder.price')} id="choice-price" width="w-32">
          <p id="choice-price" className="flex h-control items-center text-body text-text" data-testid="choice-price">
            {t('ai.builder.perMinute', { price: minutePrice(format, price) })}
          </p>
        </Choice>
      ) : null}
    </>
  );
}

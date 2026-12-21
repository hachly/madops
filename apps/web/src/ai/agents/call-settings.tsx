// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { Field } from '../common.tsx';
import type { LiveAgent } from '../types.ts';
import { useAgentOptions } from './options.ts';
import { AGENT_READS, SectionCard, useSection } from './section.tsx';

function CallsOff() {
  const { t } = useApp();
  return <p className="text-body text-text-secondary">{t('ai.builder.callsOff')}</p>;
}

export function CallSettingsCard({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const s = useSection(
    agent,
    (a) => ({ maxMinutes: a.voice?.maxMinutes ?? 10, silence: a.voice?.silence ?? null, interruptions: a.voice?.interruptions ?? 'allow', voicemail: a.voice?.voicemail ?? '' }),
    (d) => ({ maxMinutes: d.maxMinutes, silence: d.silence, interruptions: d.interruptions, voicemail: d.voicemail.trim() ? d.voicemail : null }),
    'live-ai-agents.voice.set',
  );
  const d = s.draft;
  const set = (patch: Partial<typeof d>) => s.setDraft({ ...d, ...patch });
  return (
    <SectionCard id="call-settings" title={t('ai.builder.callSettings')} summary={agent.voice?.on ? t('ai.builder.callSettingsSummary', { minutes: String(agent.voice.maxMinutes) }) : t('ai.builder.callsOffShort')} {...(agent.voice?.on ? { state: s } : {})}>
      {!agent.voice?.on ? (
        <CallsOff />
      ) : (
        <>
          <Field label={t('ai.agent.voice.maxMinutes')} htmlFor="call-max" error={s.problem('maxMinutes')}>
            <Input id="call-max" type="number" min={1} className="w-24 font-mono text-mono" value={d.maxMinutes} onChange={(e) => set({ maxMinutes: Math.max(1, Number(e.target.value) || 1) })} />
          </Field>
          <Field label={t('ai.agent.voice.interruptions')} htmlFor="call-interruptions">
            <Select value={d.interruptions} onValueChange={(next) => set({ interruptions: next as typeof d.interruptions })}>
              <SelectTrigger id="call-interruptions">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="allow">{t('ai.agent.voice.interruptAllow')}</SelectItem>
                <SelectItem value="finish-sentence">{t('ai.agent.voice.interruptFinish')}</SelectItem>
              </SelectContent>
            </Select>
          </Field>
          <label className="flex items-center gap-2 text-body text-text">
            <Switch checked={d.silence !== null} onCheckedChange={(on) => set({ silence: on ? { seconds: 10, prompt: '' } : null })} />
            {t('ai.agent.voice.silence')}
          </label>
          {d.silence ? (
            <div className="flex flex-col gap-3">
              <Field label={t('ai.agent.voice.silenceSeconds')} htmlFor="call-silence-seconds">
                <Input id="call-silence-seconds" type="number" min={1} className="w-24 font-mono text-mono" value={d.silence.seconds} onChange={(e) => d.silence && set({ silence: { ...d.silence, seconds: Math.max(1, Number(e.target.value) || 1) } })} />
              </Field>
              <Field label={t('ai.agent.voice.silencePrompt')} htmlFor="call-silence-prompt" error={s.problem('silence.prompt')}>
                <Input id="call-silence-prompt" value={d.silence.prompt} onChange={(e) => d.silence && set({ silence: { ...d.silence, prompt: e.target.value } })} />
              </Field>
            </div>
          ) : null}
          <Field label={t('ai.builder.voicemail')} htmlFor="call-voicemail" hint={t('ai.builder.voicemailHint')} error={s.problem('voicemail')}>
            <Textarea id="call-voicemail" rows={2} value={d.voicemail} onChange={(e) => set({ voicemail: e.target.value })} />
          </Field>
        </>
      )}
    </SectionCard>
  );
}

export function NoticesCard({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const s = useSection(
    agent,
    (a) => ({ aiNotice: a.voice?.aiNotice ?? null, recording: a.voice?.recording ?? false, transcripts: a.voice?.transcripts ?? false, recordingNotice: a.voice?.recordingNotice ?? null }),
    (d) => ({ aiNotice: d.aiNotice, recording: d.recording, transcripts: d.transcripts, recordingNotice: d.recordingNotice !== null && d.recordingNotice.trim() ? d.recordingNotice : null }),
    'live-ai-agents.voice.set',
  );
  const d = s.draft;
  const saidNotice = agent.voice?.aiNotice ?? null;
  return (
    <SectionCard id="notices" title={t('ai.builder.notices')} summary={agent.voice?.on ? (saidNotice ?? t('ai.builder.aiNoticeOff')) : t('ai.builder.callsOffShort')} {...(agent.voice?.on ? { state: s } : {})}>
      {!agent.voice?.on ? (
        <CallsOff />
      ) : (
        <>
          <label className="flex items-center gap-2 text-body text-text">
            <Switch checked={d.aiNotice !== null} onCheckedChange={(on) => s.setDraft({ ...d, aiNotice: on ? (saidNotice ?? t('ai.builder.aiNoticeDefault')) : null })} data-testid="notice-ai-switch" />
            {t('ai.builder.aiNoticeOn')}
          </label>
          {d.aiNotice !== null ? (
            <Field label={t('ai.builder.aiNoticeWords')} htmlFor="notice-ai" error={s.problem('aiNotice')}>
              <Textarea id="notice-ai" rows={2} value={d.aiNotice} onChange={(e) => s.setDraft({ ...d, aiNotice: e.target.value })} data-testid="notice-ai" />
            </Field>
          ) : null}
          <label className="flex items-center gap-2 text-body text-text">
            <Switch checked={d.recording} onCheckedChange={(recording) => s.setDraft({ ...d, recording })} />
            {t('ai.agent.voice.recording')}
          </label>
          <label className="flex items-center gap-2 text-body text-text">
            <Switch checked={d.transcripts} onCheckedChange={(transcripts) => s.setDraft({ ...d, transcripts })} />
            {t('ai.agent.voice.transcripts')}
          </label>
          {d.recording || d.transcripts ? (
            <>
              <label className="flex items-center gap-2 text-body text-text">
                <Switch checked={d.recordingNotice !== null} onCheckedChange={(on) => s.setDraft({ ...d, recordingNotice: on ? t('ai.builder.recordingNoticeDefault') : null })} data-testid="notice-recording-switch" />
                {t('ai.builder.recordingNoticeOn')}
              </label>
              {d.recordingNotice !== null ? (
                <Field label={t('ai.builder.aiNoticeWords')} htmlFor="notice-recording" hint={t('ai.builder.recordingNoticeHint')} error={s.problem('recordingNotice')}>
                  <Textarea id="notice-recording" rows={2} value={d.recordingNotice} onChange={(e) => s.setDraft({ ...d, recordingNotice: e.target.value })} data-testid="notice-recording" />
                </Field>
              ) : null}
            </>
          ) : null}
        </>
      )}
    </SectionCard>
  );
}

export function modelName(id: string, t: ReturnType<typeof useApp>['t'], names: Readonly<Record<string, string>> = {}): string {
  const name =
    names[id] ??
    id
    .replace(/(\d)-(?=\d)/g, '$1.')
    .replace('flash-lite', 'flash_lite')
    .split('-')
    .map((w) => (w === 'gpt' ? 'GPT' : w === 'flash_lite' ? 'Flash-Lite' : w ? w[0]?.toUpperCase() + w.slice(1) : w))
    .join(' ');
  const hint = /lite/.test(id) ? 'fastest' : /hydrogen/.test(id) ? 'slower' : null;
  return hint ? t('ai.builder.modelHinted', { name, hint: t(`ai.builder.modelHint.${hint}` as MessageKey) }) : name;
}

export function AdvancedCard({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const act = useAct();
  const options = useAgentOptions();
  const models = options?.models ?? [];
  return (
    <SectionCard id="advanced" title={t('ai.builder.advanced')} summary={null}>
      <Field label={t('ai.builder.brain')} htmlFor="advanced-model">
        <Select value={agent.model} onValueChange={(next) => {
          if (models.includes(next)) void act({ tool: 'live-ai-agents.update', input: { id: agent.id, model: next }, done: () => t('ai.builder.savedAdvanced'), refresh: AGENT_READS });
        }}>
          <SelectTrigger id="advanced-model" data-testid="advanced-model">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {[...new Set([agent.model, ...models])].map((m) => (
              <SelectItem key={m} value={m}>
                {modelName(m, t)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
    </SectionCard>
  );
}

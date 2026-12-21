// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, Icon, Input, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { ArrowDown, ArrowUp, BellOff, MessageSquareText, Minus, Pencil, Plus, Send, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadOnlyNotice, useSettingsChange } from '../../settings/access.tsx';
import { RadioCard } from '../parts.tsx';
import { SectionTitle } from './common.tsx';

type Settings = ToolOutput<'reputation.settings.get'>;
type Mode = Settings['aiMode'];
const MODES: readonly { id: Mode; icon: typeof Send }[] = [
  { id: 'auto', icon: Send },
  { id: 'suggest', icon: MessageSquareText },
  { id: 'off', icon: BellOff },
];
const UNITS = ['minutes', 'hours', 'days'] as const;

export function ReviewsAi() {
  const { t } = useApp();
  const settings = useToolQuery('reputation.settings.get', {});
  return (
    <div className="flex flex-col gap-6" data-testid="reputation-reviews-ai">
      <SectionTitle title={t('reputation.settings.section.reviews-ai')} />
      <ReadOnlyNotice />
      {settings.data ? <AiForm key={JSON.stringify([settings.data.aiMode, settings.data.aiWait, settings.data.aiInstructions])} settings={settings.data} /> : <Skeleton className="h-40 w-full rounded-lg" />}
      {settings.data ? <AgentsCard agents={settings.data.aiAgents} off={settings.data.aiMode === 'off'} /> : null}
    </div>
  );
}

function AiForm({ settings }: { settings: Settings }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [mode, setMode] = useState(settings.aiMode);
  const [wait, setWait] = useState(settings.aiWait);
  const [instructions, setInstructions] = useState(settings.aiInstructions ?? '');
  const changed = mode !== settings.aiMode || wait.value !== settings.aiWait.value || wait.unit !== settings.aiWait.unit || (instructions.trim() || null) !== settings.aiInstructions;
  const save = () => void change({ tool: 'reputation.settings.update', input: { aiMode: mode, aiWait: wait, aiInstructions: instructions.trim() || null }, manage: true, done: () => t('reputation.settings.saved'), refresh: ['reputation.settings.get', 'reputation.overview.get'] });
  const reset = () => {
    setMode(settings.aiMode);
    setWait(settings.aiWait);
    setInstructions(settings.aiInstructions ?? '');
  };
  return (
    <div className="flex flex-col gap-6">
      <div role="radiogroup" aria-label={t('reputation.settings.section.reviews-ai')} className="flex flex-wrap gap-3">
        {MODES.map((m) => (
          <RadioCard key={m.id} checked={mode === m.id} onSelect={() => setMode(m.id)} icon={m.icon} title={t(`reputation.ai.mode.${m.id}` as MessageKey)} {...(m.id === 'off' ? {} : { description: t(`reputation.ai.mode.${m.id}.line` as MessageKey) })} testId={`ai-mode-${m.id}`} />
        ))}
      </div>
      <fieldset disabled={mode === 'off'} className="flex flex-col gap-4 disabled:opacity-60">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="ai-wait">{t('reputation.ai.wait')}</Label>
          <div className="flex flex-wrap items-center gap-2">
            <div className="flex items-center rounded-md border border-border-strong bg-surface">
              <Input id="ai-wait" className="w-24 border-0" type="number" min={0} value={wait.value} onChange={(e) => setWait({ ...wait, value: Math.max(0, Math.round(Number(e.target.value) || 0)) })} data-testid="ai-wait" />
              <Button size="icon-sm" variant="ghost" aria-label={t('reputation.ai.less')} onClick={() => setWait({ ...wait, value: Math.max(0, wait.value - 1) })}>
                <Icon icon={Minus} size="sm" />
              </Button>
              <Button size="icon-sm" variant="ghost" aria-label={t('reputation.ai.more')} onClick={() => setWait({ ...wait, value: wait.value + 1 })}>
                <Icon icon={Plus} size="sm" />
              </Button>
            </div>
            <Select value={wait.unit} onValueChange={(v) => setWait({ ...wait, unit: v as (typeof UNITS)[number] })}>
              <SelectTrigger className="w-40" aria-label={t('reputation.ai.unit')} data-testid="ai-wait-unit">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {UNITS.map((u) => (
                  <SelectItem key={u} value={u}>
                    {t(`reputation.ai.unit.${u}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="ai-instructions">{t('reputation.ai.instructions')}</Label>
          <Textarea id="ai-instructions" rows={3} maxLength={2000} value={instructions} placeholder={t('reputation.ai.instructionsHint')} onChange={(e) => setInstructions(e.target.value)} data-testid="ai-instructions" />
        </div>
      </fieldset>
      <div className="flex justify-end gap-2">
        <Button variant="ghost" disabled={!changed} onClick={reset}>
          {t('records.cancel')}
        </Button>
        <Button variant="primary" disabled={!changed} onClick={save} data-testid="ai-save">
          {t('reputation.settings.save')}
        </Button>
      </div>
    </div>
  );
}

type Agent = Settings['aiAgents'][number];
const TONES: readonly Agent['tone'][] = ['friendly', 'professional', 'warm', 'enthusiastic', 'apologetic', 'concise'];
const STARS = [5, 4, 3, 2, 1] as const;
const MAX_AGENTS = 10;
const BLANK: Agent = { name: '', ratings: [4, 5], sites: [], tone: 'friendly', instructions: null, mode: 'suggest' };

function AgentsCard({ agents, off }: { agents: readonly Agent[]; off: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const offered = useToolQuery('review-sources.sites', {}).data?.sites ?? [];
  const sites = [...offered, { name: 'store', label: t('reputation.ai.agents.storeSite') }];
  const [editing, setEditing] = useState<{ index: number | null; agent: Agent } | null>(null);
  const save = (next: Agent[]) => change({ tool: 'reputation.settings.update', input: { aiAgents: next }, manage: true, done: () => t('reputation.settings.saved'), refresh: ['reputation.settings.get'] });
  const move = (from: number, to: number) => {
    const next = [...agents];
    const [item] = next.splice(from, 1);
    if (item) next.splice(to, 0, item);
    void save(next);
  };
  const siteNames = (a: Agent) => (a.sites.length === 0 ? t('reputation.ai.agents.everySite') : a.sites.map((s) => sites.find((x) => x.name === s)?.label ?? s).join(', '));
  return (
    <div className="flex flex-col gap-3 border-t border-border pt-6" data-testid="ai-agents">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex flex-col gap-1">
          <p className="text-body-medium text-text">{t('reputation.ai.agents.title')}</p>
          {off ? <p className="text-small text-text-muted">{t('reputation.ai.agents.off')}</p> : null}
        </div>
        <Button disabled={agents.length >= MAX_AGENTS} onClick={() => setEditing({ index: null, agent: BLANK })} data-testid="ai-agent-add">
          <Icon icon={Plus} size="sm" />
          {t('reputation.ai.agents.add')}
        </Button>
      </div>
      {agents.length > 0 ? (
        <Table aria-label={t('reputation.ai.agents.title')}>
          <TableHeader>
            <TableRow>
              <TableHead>{t('reputation.ai.agents.name')}</TableHead>
              <TableHead>{t('reputation.ai.agents.ratings')}</TableHead>
              <TableHead>{t('reputation.ai.agents.sites')}</TableHead>
              <TableHead>{t('reputation.ai.agents.tone')}</TableHead>
              <TableHead>{t('reputation.ai.agents.mode')}</TableHead>
              <TableHead className="text-end">{t('reputation.ai.agents.actions')}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {agents.map((a, i) => (
              <TableRow key={`${i}-${a.name}`} data-testid="ai-agent-row">
                <TableCell>{a.name}</TableCell>
                <TableCell>{t('reputation.ai.agents.stars', { stars: a.ratings.join(', ') })}</TableCell>
                <TableCell>{siteNames(a)}</TableCell>
                <TableCell>{t(`reputation.ai.agents.tone.${a.tone}` as MessageKey)}</TableCell>
                <TableCell>{t(`reputation.ai.mode.${a.mode}` as MessageKey)}</TableCell>
                <TableCell className="text-end">
                  <Button size="icon-sm" variant="ghost" disabled={i === 0} aria-label={t('reputation.ai.agents.up', { name: a.name })} onClick={() => move(i, i - 1)}>
                    <Icon icon={ArrowUp} size="sm" />
                  </Button>
                  <Button size="icon-sm" variant="ghost" disabled={i === agents.length - 1} aria-label={t('reputation.ai.agents.down', { name: a.name })} onClick={() => move(i, i + 1)}>
                    <Icon icon={ArrowDown} size="sm" />
                  </Button>
                  <Button size="icon-sm" variant="ghost" aria-label={t('reputation.ai.agents.edit', { name: a.name })} onClick={() => setEditing({ index: i, agent: a })} data-testid="ai-agent-edit">
                    <Icon icon={Pencil} size="sm" />
                  </Button>
                  <Button size="icon-sm" variant="ghost" aria-label={t('reputation.ai.agents.remove', { name: a.name })} onClick={() => void save(agents.filter((_, j) => j !== i))} data-testid="ai-agent-remove">
                    <Icon icon={Trash2} size="sm" />
                  </Button>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      ) : (
        <p className="text-small text-text-muted">{t('reputation.ai.agents.none')}</p>
      )}
      <AgentDialog
        editing={editing}
        sites={sites}
        onClose={() => setEditing(null)}
        onSave={async (agent) => {
          if (!editing) return;
          const next = editing.index === null ? [...agents, agent] : agents.map((a, j) => (j === editing.index ? agent : a));
          if ((await save(next)).ok) setEditing(null);
        }}
      />
    </div>
  );
}

function AgentDialog({ editing, sites, onClose, onSave }: { editing: { index: number | null; agent: Agent } | null; sites: readonly { name: string; label: string }[]; onClose: () => void; onSave: (agent: Agent) => Promise<void> }) {
  const { t } = useApp();
  const [agent, setAgent] = useState<Agent>(BLANK);
  const [opened, setOpened] = useState<typeof editing>(null);
  if (editing !== opened) {
    setOpened(editing);
    if (editing) setAgent(editing.agent);
  }
  const set = (patch: Partial<Agent>) => setAgent({ ...agent, ...patch });
  const ready = agent.name.trim() !== '' && agent.ratings.length > 0;
  return (
    <Dialog open={editing !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t(editing?.index === null ? 'reputation.ai.agents.add' : 'reputation.ai.agents.editTitle')} closeLabel={t('shell.close')} data-testid="ai-agent-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (ready) void onSave({ ...agent, name: agent.name.trim(), instructions: agent.instructions?.trim() || null });
          }}
        >
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="ai-agent-name">{t('reputation.ai.agents.name')}</Label>
            <Input id="ai-agent-name" maxLength={60} value={agent.name} onChange={(e) => set({ name: e.target.value })} data-testid="ai-agent-name" />
          </div>
          <fieldset className="flex flex-col gap-1.5">
            <legend className="pb-1.5 text-body-medium text-text">{t('reputation.ai.agents.ratings')}</legend>
            <div className="flex flex-wrap gap-4">
              {STARS.map((s) => (
                <Label key={s} className="flex items-center gap-2 text-body">
                  <Checkbox checked={agent.ratings.includes(s)} onCheckedChange={(on) => set({ ratings: on === true ? [...agent.ratings, s] : agent.ratings.filter((r) => r !== s) })} data-testid={`ai-agent-rating-${s}`} />
                  {t('reputation.stars', { count: s })}
                </Label>
              ))}
            </div>
          </fieldset>
          <fieldset className="flex flex-col gap-1.5">
            <legend className="pb-1.5 text-body-medium text-text">{t('reputation.ai.agents.sites')}</legend>
            <p className="text-caption text-text-muted">{t('reputation.ai.agents.sitesHint')}</p>
            <div className="flex flex-wrap gap-4">
              {sites.map((s) => (
                <Label key={s.name} className="flex items-center gap-2 text-body">
                  <Checkbox checked={agent.sites.includes(s.name)} onCheckedChange={(on) => set({ sites: on === true ? [...agent.sites, s.name] : agent.sites.filter((x) => x !== s.name) })} data-testid={`ai-agent-site-${s.name}`} />
                  {s.label}
                </Label>
              ))}
            </div>
          </fieldset>
          <div className="flex flex-wrap gap-4">
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="ai-agent-tone">{t('reputation.ai.agents.tone')}</Label>
              <Select value={agent.tone} onValueChange={(v) => set({ tone: v as Agent['tone'] })}>
                <SelectTrigger id="ai-agent-tone" className="w-56" data-testid="ai-agent-tone">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {TONES.map((tone) => (
                    <SelectItem key={tone} value={tone}>
                      {t(`reputation.ai.agents.tone.${tone}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="ai-agent-mode">{t('reputation.ai.agents.mode')}</Label>
              <Select value={agent.mode} onValueChange={(v) => set({ mode: v as Agent['mode'] })}>
                <SelectTrigger id="ai-agent-mode" className="w-56" data-testid="ai-agent-mode">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {MODES.map((m) => (
                    <SelectItem key={m.id} value={m.id}>
                      {t(`reputation.ai.agents.mode.${m.id}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="ai-agent-instructions">{t('reputation.ai.instructions')}</Label>
            <Textarea id="ai-agent-instructions" rows={3} maxLength={500} value={agent.instructions ?? ''} placeholder={t('reputation.ai.instructionsHint')} onChange={(e) => set({ instructions: e.target.value })} data-testid="ai-agent-instructions" />
          </div>
          <div className="flex justify-end gap-2">
            <Button type="button" variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!ready} data-testid="ai-agent-save">
              {t('reputation.settings.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

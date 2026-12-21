// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, EmptyState, Icon, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Textarea } from '@mados/ui';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, Bot, FlaskConical, Hammer, MoreHorizontal, Pencil, Rocket, Upload } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { ReadCache, useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, useAct } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { MergeFieldPicker, withMergeField } from '../../shared/merge-fields.tsx';
import { AgentStatusBadge, agentType, Field, NameDialog } from '../common.tsx';
import type { LiveAgent } from '../types.ts';
import { AdvancedCard, CallSettingsCard, NoticesCard } from './call-settings.tsx';
import { CopyDialog, ReachOutSection, ShareDialog } from './reach-out.tsx';
import { AGENT_READS, SectionCard, useSection } from './section.tsx';
import { Choice, VoiceChoices } from './voice-mode.tsx';
import { ActionsSection, AddSteps, ChannelsSection, GoalsSection, HandoffSection, HoursSection, KnowledgeSection, StepsSection } from './sections.tsx';
import { TestConsole, TestPanel } from './test-console.tsx';
import { LogSection, VersionsSection } from './versions-log.tsx';
import { SpendingSection } from './voice-spending.tsx';

type Tab = 'build' | 'deploy';

export function AgentScreen() {
  const { subAccountId, agentId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !agentId) return <ModulePage module="ai-agents" />;
  return <AgentBuilder key={agentId} subAccountId={subAccountId} agentId={agentId} />;
}

function AgentBuilder({ subAccountId, agentId }: { subAccountId: string; agentId: string }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const navigate = useNavigate();
  const found = useToolQuery('live-ai-agents.get', { id: agentId });
  const [tab, setTab] = useState<Tab>('build');
  const [testing, setTesting] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [copying, setCopying] = useState(false);
  const [sharing, setSharing] = useState(false);
  const [advanced, setAdvanced] = useState(false);
  const agent = found.data;
  const back = (
    <Button size="icon" variant="ghost" asChild>
      <Link to="/s/$subAccountId/ai-agents" params={{ subAccountId }} aria-label={t('module.ai-agents')} data-testid="back-to-list">
        <Icon icon={ArrowLeft} className="rtl:-scale-x-100" />
      </Link>
    </Button>
  );

  if (!agent) {
    return (
      <div className="flex h-dvh flex-col gap-3 bg-bg p-4 md:p-6">
        {back}
        {found.error ? (
          <EmptyState icon={Bot} title={found.error.code === 'not_found' ? t('ai.agent.notFound') : t('ai.readError')} description={found.error.message} />
        ) : (
          <div className="flex flex-col gap-2" aria-busy="true">
            <Skeleton className="h-row w-64" />
            <Skeleton className="h-row w-full" />
          </div>
        )}
      </div>
    );
  }

  const store = (next: LiveAgent) => api.cache.set(ReadCache.key('live-ai-agents.get', { id: agent.id }), next);
  const publish = async () => {
    const answer = await act({ tool: 'live-ai-agents.publish', input: { id: agent.id }, done: (r) => t('ai.agent.published', { name: agent.name, version: r.version }), refresh: AGENT_READS });
    if (answer) store(answer.agent);
  };
  const rename = async (name: string) => {
    try {
      const { data } = await api.change('live-ai-agents.update', { id: agent.id, name });
      store(data);
      api.cache.invalidate('live-ai-agents.list');
      return null;
    } catch (caught) {
      return errorOf(caught);
    }
  };
  const canPublish = agent.status !== 'live' || agent.draftChanged;

  return (
    <div className="flex h-dvh flex-col bg-bg text-text" data-testid="agent-builder">
      <header className="flex min-h-14 shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-border bg-surface px-3 py-2">
        {back}
        <button type="button" className="group flex min-w-0 items-center gap-1.5 rounded-md px-1 text-start" onClick={() => setRenaming(true)} aria-label={t('ai.agent.rename', { name: agent.name })} data-testid="agent-name">
          <span className="truncate text-title-md text-text">{agent.name}</span>
          <Icon icon={Pencil} size="sm" className="shrink-0 text-text-muted group-hover:text-text" />
        </button>
        <AgentStatusBadge agent={agent} />
        <span className="text-body text-text-secondary max-md:hidden">{t(`ai.type.${agentType(agent)}` as MessageKey)}</span>
        {agent.draftChanged && agent.status === 'live' ? <Badge tone="warning">{t('ai.agent.draftChanged')}</Badge> : null}
        <div className="flex items-center gap-0.5 rounded-md border border-border bg-bg p-0.5 md:mx-auto" role="tablist" aria-label={t('ai.builder.tabs')}>
          {(['build', 'deploy'] as const).map((id) => (
            <Button key={id} role="tab" aria-selected={tab === id} size="sm" variant={tab === id ? 'secondary' : 'ghost'} onClick={() => setTab(id)} data-testid={`tab-${id}`}>
              <Icon icon={id === 'build' ? Hammer : Rocket} size="sm" />
              {t(`ai.builder.tab.${id}` as MessageKey)}
            </Button>
          ))}
        </div>
        <div className="ms-auto flex items-center gap-2 md:ms-0">
          <Button className="xl:hidden" onClick={() => setTesting(true)} data-testid="open-test">
            <Icon icon={FlaskConical} size="sm" />
            <span className="max-sm:sr-only">{t('ai.agent.test.open')}</span>
          </Button>
          <Button variant="primary" onClick={() => void publish()} disabled={!canPublish} data-testid="publish">
            <Icon icon={Upload} size="sm" />
            {t('ai.agent.publish')}
          </Button>
          <Menu>
            <MenuTrigger asChild>
              <Button size="icon" variant="ghost" aria-label={t('ai.agent.more')} data-testid="agent-menu">
                <Icon icon={MoreHorizontal} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent>
              <MenuItem onSelect={() => setRenaming(true)}>{t('ai.agent.renameItem')}</MenuItem>
              {agent.status === 'live' ? (
                <MenuItem onSelect={() => void act({ tool: 'live-ai-agents.unpublish', input: { id: agent.id }, done: () => t('ai.agent.unpublished', { name: agent.name }), refresh: AGENT_READS }).then((next) => next && store(next))} data-testid="unpublish">
                  {t('ai.agent.unpublish')}
                </MenuItem>
              ) : null}
              <MenuItem onSelect={() => setCopying(true)} data-testid="copy-agent">
                {t('ai.list.copy')}
              </MenuItem>
              <MenuItem onSelect={() => setSharing(true)} data-testid="share-agent">
                {t('ai.agent.share.item')}
              </MenuItem>
              <MenuSeparator />
              <MenuItem
                className="text-danger"
                onSelect={() => void act({ tool: 'live-ai-agents.delete', input: { id: agent.id }, done: () => t('ai.list.deleted', { name: agent.name }), refresh: ['live-ai-agents.list'] }).then((gone) => gone && void navigate({ to: '/s/$subAccountId/ai-agents', params: { subAccountId } }))}
              >
                {t('ai.list.delete')}
              </MenuItem>
            </MenuContent>
          </Menu>
        </div>
      </header>

      {agent.needs.length > 0 ? (
        <div className="shrink-0 border-b border-border px-4 py-2">
          <Notice
            tone="warning"
            title={t('ai.agent.needs')}
            description={
              <ul className="list-disc ps-4">
                {agent.needs.map((need) => (
                  <li key={`${need.kind}-${need.name}`}>{need.detail}</li>
                ))}
              </ul>
            }
          />
        </div>
      ) : null}

      {tab === 'build' ? (
        <>
          <ChoicesRow agent={agent} />
          <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto bg-surface-subtle p-5 xl:flex-row xl:overflow-hidden">
            <Column className="min-w-0 xl:flex-1" testId="column-instructions">
              <InstructionsEditor agent={agent} />
            </Column>
            <Column className="xl:w-104 xl:shrink-0" testId="column-settings">
              <StepsSection agent={agent} />
              <ActionsSection agent={agent} />
              <KnowledgeSection agent={agent} subAccountId={subAccountId} />
              <GoalsSection agent={agent} />
              <HandoffSection agent={agent} />
              <CallSettingsCard agent={agent} />
              <NoticesCard agent={agent} />
              <AddSteps agent={agent} />
              {agent.voice?.on === true ? null : (
                <>
                  <label className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface px-3 py-2.5 text-body text-text">
                    <span>{t('ai.builder.showAdvanced')}</span>
                    <Switch checked={advanced} onCheckedChange={setAdvanced} data-testid="show-advanced" />
                  </label>
                  {advanced ? <AdvancedCard agent={agent} /> : null}
                </>
              )}
            </Column>
            <aside className="hidden min-h-0 flex-col rounded-lg border border-border bg-surface p-5 xl:flex xl:w-96 xl:shrink-0 2xl:w-104" aria-label={t('ai.agent.test.panel')} data-testid="agent-test-panel">
              <TestPanel agent={agent} />
            </aside>
          </div>
        </>
      ) : (
        <div className="min-h-0 flex-1 overflow-y-auto bg-surface-subtle p-5">
          <div className="mx-auto flex max-w-180 flex-col gap-4" data-testid="deploy">
            <AnswerCalls agent={agent} />
            <ChannelsSection agent={agent} subAccountId={subAccountId} />
            <ReachOutSection agent={agent} />
            <RepliesCard agent={agent} />
            <HoursSection agent={agent} />
            <SpendingSection agent={agent} />
            <VersionsSection agent={agent} />
            <LogSection agent={agent} />
          </div>
        </div>
      )}

      <TestConsole agent={agent} open={testing} onOpenChange={setTesting} />
      <ShareDialog agent={agent} open={sharing} onClose={() => setSharing(false)} />
      <CopyDialog agent={agent} open={copying} onClose={() => setCopying(false)} onCopied={(copy, to) => void navigate({ to: '/s/$subAccountId/ai-agents/agents/$agentId', params: { subAccountId: to, agentId: copy.id } })} />
      <NameDialog open={renaming} title={t('ai.agent.renameItem')} label={t('ai.list.name')} initial={agent.name} submit={t('ai.save')} onClose={() => setRenaming(false)} onDone={rename} testId="rename-agent" />
    </div>
  );
}

function Column({ className, testId, children }: { className: string; testId: string; children: ReactNode }) {
  return (
    <div className={`flex flex-col gap-3 xl:min-h-0 xl:overflow-y-auto ${className}`} data-testid={testId}>
      {children}
    </div>
  );
}

function ChoicesRow({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const act = useAct();
  const voices = useToolQuery('live-ai-agents.voices.list', {});
  const calls = agent.voice?.on === true;
  const voiceSet = (input: Omit<ToolInput<'live-ai-agents.voice.set'>, 'id'>, done: string) =>
    void act({ tool: 'live-ai-agents.voice.set', input: { id: agent.id, ...input }, done: () => done, refresh: AGENT_READS });
  const all = voices.data?.voices ?? [];
  const language = agent.voice?.languages[0] ?? '';
  const other = agent.voice?.otherLanguages?.[0] ?? NO_OTHER;
  const languages = [...new Set(all.flatMap((v) => v.languages))].sort();
  return (
    <div className="flex shrink-0 flex-wrap items-end gap-x-5 gap-y-3 border-b border-border bg-surface px-5 py-3" data-testid="choices-row">
      <VoiceChoices agent={agent} />
      <Choice label={t('ai.builder.language')} id="choice-language" width="w-44">
        <Select value={language} disabled={!calls} onValueChange={(next) => voiceSet({ languages: [next] }, t('ai.builder.savedLanguage'))}>
          <SelectTrigger id="choice-language" data-testid="choice-language">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {languages.map((l) => (
              <SelectItem key={l} value={l}>
                {languageName(l)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Choice>
      <Choice label={t('ai.builder.alsoSpeaks')} id="choice-other-language" width="w-44">
        <Select value={other} disabled={!calls} onValueChange={(next) => voiceSet({ otherLanguages: next === NO_OTHER ? [] : [next, ...(agent.voice?.otherLanguages ?? []).slice(1).filter((l) => l !== next)] }, t('ai.builder.savedOtherLanguage'))}>
          <SelectTrigger id="choice-other-language" data-testid="choice-other-language">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NO_OTHER}>{t('ai.builder.alsoSpeaksNone')}</SelectItem>
            {languages
              .filter((l) => l.split('-')[0] !== language.split('-')[0])
              .map((l) => (
                <SelectItem key={l} value={l}>
                  {languageName(l)}
                </SelectItem>
              ))}
          </SelectContent>
        </Select>
      </Choice>
      {!calls ? <span className="pb-2 text-body text-text-secondary">{t('ai.builder.callsOffRow')}</span> : null}
    </div>
  );
}

const NO_OTHER = 'none';

function languageName(code: string): string {
  try {
    return new Intl.DisplayNames([navigator.language], { type: 'language' }).of(code) ?? code;
  } catch {
    return code;
  }
}

function InstructionsEditor({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const s = useSection(
    agent,
    (a) => ({ greeting: a.greeting ?? '', prompt: a.instructions.prompt ?? '' }),
    (d) => ({ greeting: d.greeting.trim() ? d.greeting : null, instructions: { prompt: d.prompt.trim() ? d.prompt : null } }),
  );
  return (
    <SectionCard id="instructions" title={t('ai.agent.section.instructions')} summary={null} fixed state={s} actions={<MergeFieldPicker onPick={(field) => s.setDraft({ ...s.draft, prompt: withMergeField(s.draft.prompt, field) })} />}>
      <Textarea
        id="agent-prompt"
        aria-label={t('ai.agent.prompt')}
        rows={22}
        className="min-h-96 resize-y text-body leading-relaxed"
        value={s.draft.prompt}
        onChange={(e) => s.setDraft({ ...s.draft, prompt: e.target.value })}
        placeholder={t('ai.builder.promptPlaceholder')}
        data-testid="agent-prompt"
      />
      <Field label={t('ai.builder.opening')} htmlFor="agent-greeting" error={s.problem('greeting')}>
        <Textarea id="agent-greeting" rows={2} className="text-body leading-relaxed" value={s.draft.greeting} onChange={(e) => s.setDraft({ ...s.draft, greeting: e.target.value })} data-testid="agent-greeting" />
      </Field>
      {agent.voice?.on ? <CallLines agent={agent} /> : null}
    </SectionCard>
  );
}

function CallLines({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const s = useSection(agent, (a) => a.voice?.callOpening ?? '', (d) => ({ callOpening: d.trim() ? d : null }), 'live-ai-agents.voice.set');
  return (
    <>
      <Field label={t('ai.builder.callOpening')} htmlFor="agent-call-opening" error={s.problem('callOpening')}>
        <Textarea id="agent-call-opening" rows={2} className="text-body leading-relaxed" value={s.draft} onChange={(e) => s.setDraft(e.target.value)} placeholder={t('ai.builder.callOpeningPlaceholder')} data-testid="agent-call-opening" />
      </Field>
      {s.dirty ? (
        <div className="flex justify-end gap-2">
          <Button size="sm" variant="ghost" onClick={s.discard} disabled={s.busy}>
            {t('ai.discard')}
          </Button>
          <Button size="sm" variant="primary" onClick={() => void s.save()} disabled={s.busy} data-testid="agent-call-lines-save">
            {t('ai.save')}
          </Button>
        </div>
      ) : null}
    </>
  );
}

function AnswerCalls({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const act = useAct();
  const voices = useToolQuery('live-ai-agents.voices.list', {});
  const on = agent.voice?.on === true;
  const voiceId = agent.voice?.voiceId ?? voices.data?.voices[0]?.id;
  return (
    <Card
      title={t('ai.agent.voice.on')}
      data-testid="answer-calls"
      actions={<Switch aria-label={t('ai.agent.voice.on')} checked={on} onCheckedChange={(next) => void act({ tool: 'live-ai-agents.voice.set', input: { id: agent.id, on: next, ...(voiceId ? { voiceId } : {}) }, done: () => t(next ? 'ai.builder.callsOn' : 'ai.builder.callsOffDone'), refresh: AGENT_READS })} data-testid="voice-switch" />}
    />
  );
}

function RepliesCard({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const s = useSection(agent, (a) => ({ mode: a.mode }), (d) => ({ mode: d.mode }));
  return (
    <SectionCard id="replies" title={t('ai.agent.mode')} summary={t(`ai.agent.mode.${agent.mode}` as MessageKey)} state={s}>
      <Select value={s.draft.mode} onValueChange={(mode) => s.setDraft({ mode: mode as typeof s.draft.mode })}>
        <SelectTrigger aria-label={t('ai.agent.mode')}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="auto">{t('ai.agent.mode.auto')}</SelectItem>
          <SelectItem value="suggest">{t('ai.agent.mode.suggest')}</SelectItem>
        </SelectContent>
      </Select>
    </SectionCard>
  );
}

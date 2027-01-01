// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, cn, EmptyState, Icon, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Textarea } from '@mados/ui';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, Bot, FlaskConical, Hammer, MoreHorizontal, Pencil, Rocket, Upload } from 'lucide-react';
import { useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { ReadCache, useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { WalletNotice } from '../../conversations/not-sent.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, useAct } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { MergeFieldPicker, withMergeField } from '../../shared/merge-fields.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { AgentStatusBadge, agentType, FeatureOffNotice, Field, NameDialog } from '../common.tsx';
import { useDeleteAgent } from '../delete-agent.tsx';
import type { LiveAgent } from '../types.ts';
import { AfterCallSection } from './after-call.tsx';
import { AdvancedCard, CallSettingsCard, NoticesCard } from './call-settings.tsx';
import { languageName } from './catalogue.ts';
import { BuilderContext, Drafts, useBuilder } from './drafts.ts';
import { isCalendarTool } from './options.ts';
import { CopyDialog, ReachOutSection, ShareDialog } from './reach-out.tsx';
import { AGENT_READS, LOCKED, SectionCard, SectionError, useSection, VOICE_READS } from './section.tsx';
import { Choice, VoiceChoices } from './voice-mode.tsx';
import { ActionsSection, AddSteps, ChannelsSection, GoalsSection, HoursSection, StepsSection } from './sections.tsx';
import { ServersSection } from './servers-section.tsx';
import { TestConsole, TestPanel } from './test-console.tsx';
import { LogSection, VersionsSection } from './versions-log.tsx';
import { SpendingSection } from './voice-spending.tsx';

type Tab = 'build' | 'deploy';

const ON_DEPLOY = ['channels', 'replies', 'hours', 'spending'];
const LIVE_AT_ONCE = ['channels', 'spending'];
const CHANGE_TOOLS = ['live-ai-agents.update'] as const;

export function AgentScreen() {
  const { subAccountId, agentId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !agentId) return <ModulePage module="ai-agents" />;
  return <Builder key={agentId} subAccountId={subAccountId} agentId={agentId} />;
}

function Builder(at: { subAccountId: string; agentId: string }) {
  const { may, probe } = useMay(CHANGE_TOOLS);
  const [drafts] = useState(() => new Drafts());
  const [tab, setTab] = useState<Tab>('build');
  const readOnly = !mayShow(may, 'live-ai-agents.update');
  const builder = useMemo(
    () => ({
      drafts,
      readOnly,
      saveScreen: async (what: 'all' | 'draft') => {
        const refused = await drafts.saveAll(what === 'draft' ? LIVE_AT_ONCE : []);
        if (refused) setTab(ON_DEPLOY.includes(refused.id) ? 'deploy' : 'build');
        return refused?.error.message ?? null;
      },
    }),
    [drafts, readOnly],
  );
  return (
    <BuilderContext value={builder}>
      {probe}
      <AgentBuilder {...at} ready={may !== undefined} tab={tab} setTab={setTab} />
    </BuilderContext>
  );
}

function NoCalendar({ agent, onPick }: { agent: LiveAgent; onPick: () => void }) {
  const { t } = useApp();
  const { readOnly } = useBuilder();
  const calendars = useToolQuery('calendars.list', {}).data?.calendars;
  const told = agent.needs.some((need) => need.kind === 'calendar');
  if (!calendars || told || !agent.tools.some(isCalendarTool) || agent.calendarIds.some((id) => calendars.some((c) => c.id === id))) return null;
  return (
    <div className="shrink-0 border-b border-border px-4 py-2">
      <Notice
        tone="warning"
        title={t(agent.calendarIds.length > 0 ? 'ai.agent.calendarGone' : 'ai.agent.calendarNone')}
        description={t('ai.agent.calendarNeeded')}
        action={
          readOnly ? null : (
            <Button size="sm" variant="secondary" onClick={onPick} data-testid="pick-calendar">
              {t('ai.agent.calendarPick')}
            </Button>
          )
        }
        data-testid="agent-no-calendar"
      />
    </div>
  );
}

function AgentBuilder({ subAccountId, agentId, ready, tab, setTab }: { subAccountId: string; agentId: string; ready: boolean; tab: Tab; setTab: (tab: Tab) => void }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const navigate = useNavigate();
  const found = useToolQuery('live-ai-agents.get', { id: agentId });
  const { drafts, readOnly, saveScreen } = useBuilder();
  const page = useRef<HTMLDivElement>(null);
  const unsaved = useSyncExternalStore(drafts.subscribe, drafts.any);
  const deleting = useDeleteAgent(() => {
    drafts.clear();
    void navigate({ to: '/s/$subAccountId/ai-agents', params: { subAccountId } });
  });
  const guard = useLeaveGuard(drafts.any);
  const [publishing, setPublishing] = useState(false);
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

  if (!agent || !ready) {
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

  const read = ReadCache.key('live-ai-agents.get', { id: agent.id });
  const store = (next: LiveAgent) => api.cache.set(read, next);
  const publish = async () => {
    setPublishing(true);
    await saveAndPublish();
    setPublishing(false);
  };
  const saveAndPublish = async () => {
    const refused = await saveScreen('all');
    if (refused !== null) return toast({ message: t('ai.agent.notPublished', { reason: refused }), tone: 'danger' });
    const now = api.cache.get<LiveAgent>(read)?.data ?? agent;
    if (now.status === 'live' && !now.draftChanged) return toast({ message: t('ai.agent.saved', { name: agent.name }) });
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
  const leaveOut = async (name: string) => {
    const answer = await act({ tool: 'live-ai-agents.update', input: { id: agent.id, leaveOut: [name] }, done: () => t('ai.agent.saved', { name: agent.name }), refresh: AGENT_READS });
    if (answer) store(answer);
  };
  const canPublish = !publishing && (unsaved || agent.status !== 'live' || agent.draftChanged);

  return (
    <div className="flex h-dvh flex-col bg-bg text-text" data-testid="agent-builder">
      <header className="flex min-h-14 shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-border bg-surface px-3 py-2">
        {back}
        <button type="button" className="group flex min-w-0 items-center gap-1.5 rounded-md px-1 text-start" onClick={() => setRenaming(true)} disabled={readOnly} aria-label={readOnly ? agent.name : t('ai.agent.rename', { name: agent.name })} data-testid="agent-name">
          <span className="truncate text-title-md text-text">{agent.name}</span>
          {readOnly ? null : <Icon icon={Pencil} size="sm" className="shrink-0 text-text-muted group-hover:text-text" />}
        </button>
        <AgentStatusBadge agent={agent} />
        <span className="text-body text-text-secondary max-md:hidden">{t(`ai.type.${agentType(agent)}` as MessageKey)}</span>
        {agent.draftChanged && agent.status === 'live' ? <Badge tone="warning">{t('ai.agent.draftChanged')}</Badge> : null}
        <div className="flex items-center gap-0.5 rounded-md border border-border bg-bg p-0.5 md:mx-auto" role="tablist" aria-label={t('ai.builder.tabs')}>
          {(['build', 'deploy'] as const).map((id) => (
            <Button
              key={id}
              role="tab"
              aria-selected={tab === id}
              size="sm"
              variant={tab === id ? 'secondary' : 'ghost'}
              onClick={() => {
                page.current?.scrollTo(0, 0);
                setTab(id);
              }}
              data-testid={`tab-${id}`}
            >
              <Icon icon={id === 'build' ? Hammer : Rocket} size="sm" />
              {t(`ai.builder.tab.${id}` as MessageKey)}
            </Button>
          ))}
        </div>
        <div className={cn('ms-auto flex items-center gap-2 md:ms-0', readOnly && 'hidden')}>
          <Button className="xl:hidden" onClick={() => setTesting(true)} data-testid="open-test">
            <Icon icon={FlaskConical} size="sm" className="max-sm:hidden" />
            {t('ai.agent.test.open')}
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
                onSelect={() => deleting.remove(agent)}
              >
                {t('ai.list.delete')}
              </MenuItem>
            </MenuContent>
          </Menu>
        </div>
      </header>

      {guard.question}
      <FeatureOffNotice feature="live-agents" subAccountId={subAccountId} className="mx-4 my-2 shrink-0" />
      {agent.voice?.on === true && !readOnly ? <WalletNotice description={t('ai.agent.noCallsPaid')} className="mx-4 my-2 shrink-0" /> : null}
      {readOnly ? (
        <div className="shrink-0 border-b border-border px-4 py-2">
          <Notice tone="info" title={t('ai.agent.readOnly')} data-testid="agent-read-only" />
        </div>
      ) : null}
      {agent.needs.length > 0 && !readOnly ? (
        <div className="shrink-0 border-b border-border px-4 py-2">
          <Notice
            tone="warning"
            title={t('ai.agent.needs')}
            description={
              <ul className="list-disc ps-4">
                {agent.needs.map((need) => (
                  <li key={need.name}>
                    {need.detail}{' '}
                    <Button size="sm" variant="ghost" onClick={() => void leaveOut(need.name)} data-testid="need-leave-out">
                      {t('ai.agent.needs.leaveOut')}
                    </Button>
                  </li>
                ))}
              </ul>
            }
          />
        </div>
      ) : null}

      <NoCalendar
        agent={agent}
        onPick={() => {
          setTab('build');
          void navigate({ to: '.', hash: 'actions', replace: true });
        }}
      />

      <div ref={page} className="flex min-h-0 flex-1 flex-col overflow-y-auto bg-surface-subtle xl:overflow-hidden">
        {tab === 'build' ? <ChoicesRow agent={agent} /> : null}
        <div className="flex flex-col gap-5 p-5 xl:min-h-0 xl:flex-1 xl:flex-row">
          {tab === 'build' ? (
            <>
              <Column className="min-w-0 xl:flex-1" testId="column-instructions">
                <InstructionsEditor agent={agent} />
              </Column>
              <Column className="xl:w-104 xl:shrink-0" testId="column-settings">
                <ActionsSection agent={agent} subAccountId={subAccountId} />
                {agent.voice?.on === true ? <AfterCallSection agent={agent} subAccountId={subAccountId} /> : null}
                <StepsSection agent={agent} />
                <ServersSection agent={agent} />
                <GoalsSection agent={agent} />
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
            </>
          ) : (
            <Column className="min-w-0 xl:flex-1" testId="column-deploy">
              <div className="mx-auto flex w-full max-w-180 flex-col gap-4" data-testid="deploy">
                <AnswerCalls agent={agent} />
                <ChannelsSection agent={agent} subAccountId={subAccountId} />
                <ReachOutSection agent={agent} />
                <RepliesCard agent={agent} />
                <HoursSection agent={agent} />
                <SpendingSection agent={agent} />
                <VersionsSection agent={agent} />
                <LogSection agent={agent} />
              </div>
            </Column>
          )}
          {readOnly ? null : (
            <aside className="hidden min-h-0 flex-col rounded-lg border border-border bg-surface p-5 xl:flex xl:w-96 xl:shrink-0 2xl:w-104" aria-label={t('ai.agent.test.panel')} data-testid="agent-test-panel">
              <TestPanel agent={agent} titled />
            </aside>
          )}
        </div>
      </div>

      <TestConsole agent={agent} open={testing} onOpenChange={setTesting} />
      <ShareDialog agent={agent} open={sharing} onClose={() => setSharing(false)} />
      <CopyDialog agent={agent} open={copying} onClose={() => setCopying(false)} onCopied={(copy, to) => void navigate({ to: '/s/$subAccountId/ai-agents/agents/$agentId', params: { subAccountId: to, agentId: copy.id } })} />
      {deleting.dialog}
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
  const { t, format } = useApp();
  const act = useAct();
  const { readOnly } = useBuilder();
  const voices = useToolQuery('live-ai-agents.voices.list', { id: agent.id });
  const calls = agent.voice?.on === true;
  const voiceSet = (input: Omit<ToolInput<'live-ai-agents.voice.set'>, 'id'>, done: string) =>
    void act({
      tool: 'live-ai-agents.voice.set',
      input: { id: agent.id, ...input },
      done: ({ alsoChanged }) => (alsoChanged?.length ? t('ai.builder.alsoMoved', { done, to: format.list(alsoChanged.map(({ part, to }) => (part === 'voice' ? t('ai.builder.theVoice', { name: to }) : to))) }) : done),
      refresh: VOICE_READS,
    });
  const all = voices.data?.voices ?? [];
  const language = agent.voice?.languages[0] ?? '';
  const other = agent.voice?.otherLanguages?.[0] ?? NO_OTHER;
  const languages = [...new Set(all.flatMap((v) => v.languages))].sort();
  return (
    <fieldset disabled={readOnly} className={cn('flex min-w-0 shrink-0 flex-wrap items-start gap-x-5 gap-y-3 border-b border-border bg-surface px-5 py-3', LOCKED)} data-testid="choices-row">
      <VoiceChoices agent={agent} />
      <Choice label={t('ai.builder.language')} id="choice-language" width="w-44">
        <Select value={language} disabled={!calls} onValueChange={(next) => voiceSet({ languages: [next] }, t('ai.builder.savedLanguage'))}>
          <SelectTrigger id="choice-language" data-testid="choice-language">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {languages.map((l) => (
              <SelectItem key={l} value={l}>
                {languageName(l, format.dateLocale)}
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
                  {languageName(l, format.dateLocale)}
                </SelectItem>
              ))}
          </SelectContent>
        </Select>
      </Choice>
      {!calls ? <span className="self-end pb-2 text-body text-text-secondary">{t('ai.builder.callsOffRow')}</span> : null}
    </fieldset>
  );
}

const NO_OTHER = 'none';

function InstructionsEditor({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const s = useSection(
    agent,
    'instructions',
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
  const s = useSection(agent, 'call-opening', (a) => a.voice?.callOpening ?? '', (d) => ({ callOpening: d.trim() ? d : null }), 'live-ai-agents.voice.set');
  return (
    <>
      <SectionError error={s.error} />
      <Field label={t('ai.builder.callOpening')} htmlFor="agent-call-opening" error={s.problem('callOpening')}>
        <Textarea id="agent-call-opening" rows={2} className="text-body leading-relaxed" value={s.draft} onChange={(e) => s.setDraft(e.target.value)} placeholder={t('ai.builder.callOpeningPlaceholder')} data-testid="agent-call-opening" />
      </Field>
      {s.dirty ? (
        <div className="flex justify-end gap-2">
          <Button size="sm" variant="ghost" onClick={s.discard} disabled={s.busy}>
            {t('ai.discard')}
          </Button>
          <Button size="sm" variant="primary" onClick={s.save} disabled={s.busy} data-testid="agent-call-lines-save">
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
  const { readOnly } = useBuilder();
  const voices = useToolQuery('live-ai-agents.voices.list', { id: agent.id });
  const on = agent.voice?.on === true;
  const voiceId = agent.voice?.voiceId ?? voices.data?.voices[0]?.id;
  return (
    <Card
      title={t('ai.agent.voice.on')}
      data-testid="answer-calls"
      actions={<Switch aria-label={t('ai.agent.voice.on')} checked={on} disabled={readOnly} onCheckedChange={(next) => void act({ tool: 'live-ai-agents.voice.set', input: { id: agent.id, on: next, ...(voiceId ? { voiceId } : {}) }, done: ({ noCallsWhy }) => t(next ? (noCallsWhy === null ? 'ai.builder.callsOn' : 'ai.builder.callsOnUnpublished') : noCallsWhy === null ? 'ai.builder.callsOffUnpublished' : 'ai.builder.callsOffDone'), refresh: AGENT_READS })} data-testid="voice-switch" />}
    />
  );
}

function RepliesCard({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const s = useSection(agent, 'replies', (a) => ({ mode: a.mode }), (d) => ({ mode: d.mode }));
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

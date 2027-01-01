// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  EmptyState,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
  MenuSeparator,
  MenuTrigger,
  Mono,
  Notice,
  PageHeader,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { Bot, BookOpen, CalendarClock, ChevronDown, MoreHorizontal, Plus, Search, Trash2 } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { errorOf, useAct, useMoney } from '../money/common.tsx';
import { leadsTo } from '../messaging/phone/target-picker.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { IfMay, mayShow, useMay } from '../shared/may.tsx';
import { AgentStatusBadge, agentType, FeatureOffNotice, NameDialog } from './common.tsx';
import { useDeleteAgent } from './delete-agent.tsx';
import { AGENT_TYPES, type AgentsSearch, type AgentType } from './search.ts';
import { useWholeList } from '../shared/pages.tsx';

export function AgentsScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="ai-agents" />;
  return <AgentsList key={subAccountId} subAccountId={subAccountId} />;
}

interface Item {
  key: string;
  type: AgentType;
  name: string;
  title: ReactNode;
  status: ReactNode;
  detail: ReactNode;
  spend: ReactNode;
  actions: ReactNode;
}

const AGENT_TOOLS = ['live-ai-agents.create', 'live-ai-agents.update'] as const;

function AgentsList({ subAccountId }: { subAccountId: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const money = useMoney();
  const navigate = useNavigate();
  const search: AgentsSearch = useSearch({ strict: false });
  const [q, setQ] = useState(search.q ?? '');
  const [creating, setCreating] = useState<'agent' | 'knowledge' | null>(null);
  const deleting = useDeleteAgent();
  const trash = search.trash === true;
  const agents = useWholeList('live-ai-agents.list', 'agents', trash ? { trash: true } : {});
  const numbers = useToolQuery('phone-numbers.list', { includeWhatsApp: true });
  const trashed = useToolQuery('routines.list', trash ? { trash: true } : null);
  const bases = useWholeList('knowledge-bases.list', 'knowledgeBases', trash ? { trash: true } : {});
  const routines = useToolQuery('routines.list', trash ? null : {});
  const { may, probe } = useMay(AGENT_TOOLS);
  const makesAgents = may !== undefined && AGENT_TOOLS.every((tool) => mayShow(may, tool));

  const go = (next: AgentsSearch) => void navigate({ to: '/s/$subAccountId/ai-agents', params: { subAccountId }, search: next });
  const agentPage = (id: string) => ({ to: '/s/$subAccountId/ai-agents/agents/$agentId' as const, params: { subAccountId, agentId: id } });
  const kbPage = (id: string) => ({ to: '/s/$subAccountId/ai-agents/knowledge/$knowledgeBaseId' as const, params: { subAccountId, knowledgeBaseId: id } });
  const routinePage = (id: string) => ({ to: '/s/$subAccountId/ai-agents/routines/$routineId' as const, params: { subAccountId, routineId: id } });
  const NAME = 'text-body-medium text-text hover:underline';

  const answersOn = (agent: { id: string; channelAccountIds: readonly string[] }) => {
    const calls = (numbers.data?.numbers ?? []).filter((n) => leadsTo(n.routing.ring, agent.id) || leadsTo(n.routing.unanswered, agent.id) || (n.routing.hours && leadsTo(n.routing.outsideHours, agent.id))).length;
    return [agent.channelAccountIds.length ? t('ai.list.channels', { count: format.number(agent.channelAccountIds.length) }) : null, calls ? t('ai.list.calls', { count: format.number(calls) }) : null].filter(Boolean).join(' · ');
  };
  const items: Item[] = [];
  for (const agent of agents.data?.agents ?? []) {
    items.push({
      key: `agent-${agent.id}`,
      type: agentType(agent),
      name: agent.name,
      title: trash ? (
        <span className="text-body-medium text-text">{agent.name}</span>
      ) : (
        <Link {...agentPage(agent.id)} className={NAME}>
          {agent.name}
        </Link>
      ),
      status: (
        <span className="flex flex-wrap items-center gap-1">
          <AgentStatusBadge agent={agent} />
          {agent.draftChanged && agent.status === 'live' ? <Badge tone="warning">{t('ai.agent.draftChanged')}</Badge> : null}
        </span>
      ),
      detail: answersOn(agent) || <span className="text-text-muted">{t('ai.list.noChannels')}</span>,
      spend: null,
      actions: trash ? (
        <MenuItem onSelect={() => void act({ tool: 'live-ai-agents.restore', input: { id: agent.id }, done: () => t('ai.list.restored', { name: agent.name }), refresh: ['live-ai-agents.list'] })}>{t('ai.list.restore')}</MenuItem>
      ) : (
        <>
          <MenuItem onSelect={() => void navigate(agentPage(agent.id))}>{t('ai.list.open')}</MenuItem>
          {makesAgents ? (
            <MenuItem
              onSelect={() =>
                void act({ tool: 'live-ai-agents.copy', input: { id: agent.id }, done: (copy) => t('ai.list.copied', { name: copy.name }), refresh: ['live-ai-agents.list'] })
              }
            >
              {t('ai.list.copy')}
            </MenuItem>
          ) : null}
          {makesAgents || agent.status !== 'live' ? (
            <>
              <MenuSeparator />
              <MenuItem className="text-danger" onSelect={() => deleting.remove(agent)}>
                {t('ai.list.delete')}
              </MenuItem>
            </>
          ) : null}
        </>
      ),
    });
  }
  for (const base of bases.data?.knowledgeBases ?? []) {
    const busy = base.sources.filter((s) => s.status === 'processing').length;
    const failed = base.sources.filter((s) => s.status === 'failed').length;
    items.push({
      key: `kb-${base.id}`,
      type: 'knowledge',
      name: base.name,
      title: trash ? (
        <span className="text-body-medium text-text">{base.name}</span>
      ) : (
        <Link {...kbPage(base.id)} className={NAME}>
          {base.name}
        </Link>
      ),
      status: (
        <span className="flex flex-wrap items-center gap-1">
          <Badge>{t('ai.list.sources', { count: format.number(base.sources.length) })}</Badge>
          {busy ? <Badge tone="accent">{t('ai.kb.status.processing')}</Badge> : null}
          {failed ? <Badge tone="danger">{t('ai.list.failedSources', { count: format.number(failed) })}</Badge> : null}
        </span>
      ),
      detail: base.usedBy.length ? t('ai.list.usedBy', { names: base.usedBy.map((a) => a.name).join(', ') }) : <span className="text-text-muted">{t('ai.list.unused')}</span>,
      spend: null,
      actions: trash ? (
        <MenuItem onSelect={() => void act({ tool: 'knowledge-bases.restore', input: { id: base.id }, done: () => t('ai.kb.restored', { name: base.name }), refresh: ['knowledge-bases.list', 'knowledge-bases.get'] })}>{t('ai.list.restore')}</MenuItem>
      ) : (
        <>
          <MenuItem onSelect={() => void navigate(kbPage(base.id))}>{t('ai.list.open')}</MenuItem>
          <MenuSeparator />
          <MenuItem className="text-danger" onSelect={() => void act({ tool: 'knowledge-bases.delete', input: { id: base.id }, done: () => t('ai.list.deleted', { name: base.name }), refresh: ['knowledge-bases.list'] })}>
            {t('ai.list.delete')}
          </MenuItem>
        </>
      ),
    });
  }
  for (const routine of (trash ? trashed : routines).data?.routines ?? []) {
    const page = routinePage(routine.id);
    items.push({
      key: `routine-${routine.id}`,
      type: 'routine',
      name: routine.name,
      title: trash ? (
        <span className="text-body-medium text-text">{routine.name}</span>
      ) : (
        <Link {...page} className={NAME}>
          {routine.name}
        </Link>
      ),
      status: trash ? null : (
        <span className="flex flex-wrap items-center gap-1">
          <Badge tone={routine.status === 'active' ? 'success' : 'warning'}>{t(`ai.routine.status.${routine.status}` as MessageKey)}</Badge>
          {routine.grant.status !== 'active' ? <Badge tone="danger">{t(`ai.grant.status.${routine.grant.status}` as MessageKey)}</Badge> : null}
        </span>
      ),
      detail: trash ? null : routine.nextRunAt ? t('ai.list.nextRun', { at: format.dateTime(new Date(routine.nextRunAt)) }) : <span className="text-text-muted">{t('ai.list.noNextRun')}</span>,
      spend: routine.grant.spendingCap ? t('ai.spentOfCap', { spent: money(routine.grant.spent), cap: money(routine.grant.spendingCap) }) : t('ai.spentNoCap', { spent: money(routine.grant.spent) }),
      actions: trash ? (
        <MenuItem onSelect={() => void act({ tool: 'routines.restore', input: { id: routine.id }, done: () => t('ai.routine.restored', { name: routine.name }), refresh: ['routines.list', 'routines.get'] })}>{t('ai.list.restore')}</MenuItem>
      ) : (
        <>
          <MenuItem onSelect={() => void navigate(page)}>{t('ai.list.open')}</MenuItem>
          <MenuItem onSelect={() => void act({ tool: 'routines.run', input: { id: routine.id }, done: () => t('ai.routine.ran', { name: routine.name }), refresh: ['routines.list', 'routines.get'], undoable: false })}>{t('ai.routine.runNow')}</MenuItem>
          {routine.status === 'active' ? (
            <MenuItem onSelect={() => void act({ tool: 'routines.pause', input: { id: routine.id }, done: () => t('ai.routine.paused', { name: routine.name }), refresh: ['routines.list', 'routines.get'] })}>{t('ai.routine.pause')}</MenuItem>
          ) : (
            <MenuItem onSelect={() => void act({ tool: 'routines.resume', input: { id: routine.id }, done: () => t('ai.routine.resumed', { name: routine.name }), refresh: ['routines.list', 'routines.get'] })}>{t('ai.routine.resume')}</MenuItem>
          )}
          <MenuSeparator />
          <MenuItem className="text-danger" onSelect={() => void act({ tool: 'routines.delete', input: { id: routine.id }, done: () => t('ai.list.deleted', { name: routine.name }), refresh: ['routines.list'] })}>
            {t('ai.list.delete')}
          </MenuItem>
        </>
      ),
    });
  }

  const needle = (search.q ?? '').toLocaleLowerCase();
  const shown = items.filter((i) => (!search.type || i.type === search.type) && (!needle || i.name.toLocaleLowerCase().includes(needle)));
  const loading = agents.loading || bases.loading || (trash ? trashed.loading : routines.loading);
  const failed = [agents, trashed, bases, routines].find((query) => query.error && query.data === undefined);

  const create = async (name: string) => {
    try {
      if (creating === 'knowledge') {
        const { data } = await api.change('knowledge-bases.create', { name });
        api.cache.invalidate('knowledge-bases.list');
        void navigate(kbPage(data.id));
      } else {
        const { data } = await api.change('live-ai-agents.create', { name });
        api.cache.invalidate('live-ai-agents.list');
        void navigate(agentPage(data.id));
      }
      return null;
    } catch (caught) {
      return errorOf(caught);
    }
  };

  const newKnowledge = (
    <IfMay tool="knowledge-bases.create">
      <Button variant="primary" onClick={() => setCreating('knowledge')} data-testid="create-knowledge">
        <Icon icon={Plus} size="sm" />
        {t('ai.list.createKnowledge')}
      </Button>
    </IfMay>
  );
  const typeLabel = (type: AgentType) => t(`ai.type.${type}` as MessageKey);
  const typeIcon = { conversation: Bot, voice: Bot, knowledge: BookOpen, routine: CalendarClock } as const;

  return (
    <div className="flex min-h-full flex-col" data-testid="ai-agents-list">
      {probe}
      <PageHeader
        title={t('module.ai-agents')}
        actions={
          search.type === 'knowledge' && !trash ? (
            newKnowledge
          ) : (
            <IfMay tool="knowledge-bases.create">
              <Menu>
                <MenuTrigger asChild>
                  <Button variant="primary" data-testid="create-menu" disabled={trash || may === undefined}>
                    <Icon icon={Plus} size="sm" />
                    {t(makesAgents ? 'ai.list.create' : 'ai.create')}
                    <Icon icon={ChevronDown} size="sm" />
                  </Button>
                </MenuTrigger>
                <MenuContent>
                  {makesAgents ? (
                    <MenuItem onSelect={() => setCreating('agent')} data-testid="create-agent">
                      {t('ai.list.createAgent')}
                    </MenuItem>
                  ) : null}
                  <MenuItem onSelect={() => setCreating('knowledge')} data-testid="create-knowledge">
                    {t('ai.list.createKnowledge')}
                  </MenuItem>
                  <MenuItem onSelect={() => void navigate(routinePage('new'))} data-testid="create-routine">
                    {t('ai.list.createRoutine')}
                  </MenuItem>
                </MenuContent>
              </Menu>
            </IfMay>
          )
        }
      />
      <div className="flex flex-wrap items-center gap-2 px-4 py-3 md:px-6" role="toolbar" aria-label={t('ai.list.toolbar')}>
        <form
          className="relative w-full sm:w-72"
          role="search"
          onSubmit={(e) => {
            e.preventDefault();
            go({ ...(search.type ? { type: search.type } : {}), ...(q.trim() ? { q: q.trim() } : {}), ...(trash ? { trash: true } : {}) });
          }}
        >
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input className="ps-8" aria-label={t('ai.list.search')} placeholder={t('ai.list.search')} value={q} onChange={(e) => setQ(e.target.value)} data-testid="agents-search" />
        </form>
        <Select value={search.type ?? 'all'} onValueChange={(value) => go({ ...(value === 'all' ? {} : { type: value as AgentType }), ...(search.q ? { q: search.q } : {}), ...(trash ? { trash: true } : {}) })}>
          <SelectTrigger className="w-48" aria-label={t('ai.list.type')} data-testid="type-filter">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="all">{t('ai.type.all')}</SelectItem>
            {AGENT_TYPES.map((type) => (
              <SelectItem key={type} value={type}>
                {typeLabel(type)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button size="sm" variant={trash ? 'secondary' : 'ghost'} aria-pressed={trash} className="ms-auto" onClick={() => go(trash ? {} : { trash: true })} data-testid="trash-toggle">
          <Icon icon={Trash2} size="sm" />
          {t('ai.list.trash')}
        </Button>
      </div>
      <div className="flex flex-col gap-3 px-4 pb-6 md:px-6">
        <FeatureOffNotice feature="live-agents" subAccountId={subAccountId} />
        <FeatureOffNotice feature="routines" subAccountId={subAccountId} />
        {failed?.error ? (
          <Notice
            tone="danger"
            title={t('ai.readError')}
            description={failed.error.message}
            action={
              <Button size="sm" onClick={() => void failed.refresh()}>
                {t('records.retry')}
              </Button>
            }
          />
        ) : null}
        {loading ? (
          <div className="flex flex-col gap-2" aria-busy="true">
            <Skeleton className="h-row w-full" />
            <Skeleton className="h-row w-full" />
            <Skeleton className="h-row w-full" />
          </div>
        ) : null}
        {!loading && shown.length === 0 && !failed ? (
          search.type === 'knowledge' && !trash && !search.q ? (
            <EmptyState icon={BookOpen} title={t('ai.list.emptyKnowledge')} action={newKnowledge} />
          ) : trash || search.q || search.type ? (
            <EmptyState icon={Bot} title={t(trash ? 'ai.list.trashEmpty' : 'ai.list.noMatch')} />
          ) : (
            <EmptyState icon={Bot} title={t('ai.list.empty')} />
          )
        ) : null}
        {shown.length > 0 ? (
          <>
            <div className="overflow-x-auto max-md:hidden">
              <Table aria-label={t('module.ai-agents')}>
                <TableHeader>
                  <tr>
                    <TableHead>{t('ai.list.name')}</TableHead>
                    <TableHead>{t('ai.list.type')}</TableHead>
                    <TableHead>{t('ai.list.status')}</TableHead>
                    <TableHead>{t('ai.list.detail')}</TableHead>
                    <TableHead>{t('ai.list.spend')}</TableHead>
                    <TableHead>
                      <span className="sr-only">{t('ai.list.actions')}</span>
                    </TableHead>
                  </tr>
                </TableHeader>
                <TableBody>
                  {shown.map((item) => (
                    <TableRow key={item.key} data-testid="agent-row">
                      <TableCell>
                        {item.title}
                      </TableCell>
                      <TableCell>
                        <span className="flex items-center gap-1.5 text-text-secondary">
                          <Icon icon={typeIcon[item.type]} size="sm" className="text-text-muted" />
                          {typeLabel(item.type)}
                        </span>
                      </TableCell>
                      <TableCell>{item.status}</TableCell>
                      <TableCell className="text-text-secondary">{item.detail}</TableCell>
                      <TableCell>{item.spend ? <Mono className="text-mono-meta">{item.spend}</Mono> : null}</TableCell>
                      <TableCell>
                        <ItemMenu item={item} />
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
            <ul className="flex flex-col divide-y divide-border rounded-md border border-border md:hidden" aria-label={t('module.ai-agents')}>
              {shown.map((item) => (
                <li key={item.key} className="flex items-start gap-2 px-3 py-2.5" data-testid="agent-card">
                  <div className="flex min-w-0 flex-1 flex-col gap-1">
                    {item.title}
                    <span className="flex flex-wrap items-center gap-1.5 text-small text-text-muted">
                      <Icon icon={typeIcon[item.type]} size="xs" />
                      {typeLabel(item.type)}
                    </span>
                    {item.status}
                    <span className="text-small text-text-secondary">{item.detail}</span>
                    {item.spend ? <Mono className="text-mono-meta text-text-secondary">{item.spend}</Mono> : null}
                  </div>
                  <ItemMenu item={item} />
                </li>
              ))}
            </ul>
          </>
        ) : null}
      </div>
      <NameDialog
        open={creating !== null}
        title={t(creating === 'knowledge' ? 'ai.list.createKnowledge' : 'ai.list.createAgent')}
        label={t('ai.list.name')}
        initial=""
        submit={t('ai.create')}
        onClose={() => setCreating(null)}
        onDone={create}
        testId="create-dialog"
      />
      {deleting.dialog}
    </div>
  );
}

function ItemMenu({ item }: { item: Item }) {
  const { t } = useApp();
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button size="icon-sm" variant="ghost" aria-label={t('ai.list.itemActions', { name: item.name })} data-testid="agent-actions">
          <Icon icon={MoreHorizontal} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent>{item.actions}</MenuContent>
    </Menu>
  );
}

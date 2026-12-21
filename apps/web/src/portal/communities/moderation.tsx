// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactName, errorOf, useAct } from '../../money/common.tsx';
import type { Community, ModerationRule } from '../types.ts';
import { COMMUNITY_READS } from './communities-part.tsx';

export function ModerationSection({ community }: { community: Community }) {
  return (
    <div className="flex flex-col gap-4" data-testid="moderation-section">
      <RulesCard key={community.version} community={community} />
      <TryRules community={community} />
      <ReportsList communityId={community.id} />
    </div>
  );
}

const freshId = (rules: readonly ModerationRule[], kind: string): string => {
  let n = rules.length + 1;
  while (rules.some((r) => r.id === `${kind}-${n}`)) n += 1;
  return `${kind}-${n}`;
};

function RulesCard({ community }: { community: Community }) {
  const { t } = useApp();
  const act = useAct();
  const [rules, setRules] = useState<ModerationRule[]>(community.rules);
  const [error, setError] = useState<ToolCallError | null>(null);
  const dirty = JSON.stringify(rules) !== JSON.stringify(community.rules);
  const set = (id: string, change: Partial<ModerationRule>) => setRules(rules.map((r) => (r.id === id ? ({ ...r, ...change } as ModerationRule) : r)));
  return (
    <Card
      title={t('portal.moderation.rules')}
      data-testid="moderation-rules"
      actions={
        <>
          <Button size="sm" variant="ghost" onClick={() => setRules([...rules, { id: freshId(rules, 'words'), kind: 'words', words: [], on: false }])} data-testid="rule-add-words">
            <Icon icon={Plus} size="sm" />
            {t('portal.moderation.addWords')}
          </Button>
          <Button size="sm" variant="ghost" onClick={() => setRules([...rules, { id: freshId(rules, 'links'), kind: 'links-from-new-members', days: 7, on: false }])} data-testid="rule-add-links">
            <Icon icon={Plus} size="sm" />
            {t('portal.moderation.addLinks')}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-3 p-3">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        {rules.length === 0 ? <p className="text-body text-text-muted">{t('portal.moderation.noRules')}</p> : null}
        {rules.map((r) => (
          <div key={r.id} className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid="rule-row">
            <div className="flex items-center gap-2">
              <span className="min-w-0 flex-1 text-body-medium text-text">{t(r.kind === 'words' ? 'portal.moderation.wordsRule' : 'portal.moderation.linksRule')}</span>
              <Switch id={`rule-on-${r.id}`} aria-label={t(r.kind === 'words' ? 'portal.moderation.wordsRule' : 'portal.moderation.linksRule')} checked={r.on} onCheckedChange={(on) => set(r.id, { on })} />
              <Button size="icon-sm" variant="ghost" aria-label={t('portal.moderation.removeRule')} onClick={() => setRules(rules.filter((x) => x.id !== r.id))}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </div>
            {r.kind === 'words' ? (
              <Textarea
                aria-label={t('portal.moderation.words')}
                placeholder={t('portal.moderation.wordsHint')}
                value={r.words.join(', ')}
                onChange={(e) =>
                  set(r.id, {
                    words: e.target.value
                      .split(',')
                      .map((w) => w.trim())
                      .filter(Boolean),
                  })
                }
              />
            ) : (
              <label className="flex items-center gap-2 text-body text-text-secondary">
                {t('portal.moderation.linksFrom')}
                <Input type="number" min={1} max={365} className="w-20" value={String(r.days)} onChange={(e) => set(r.id, { days: Math.max(1, Number.parseInt(e.target.value, 10) || 1) })} />
                {t('portal.moderation.days')}
              </label>
            )}
          </div>
        ))}
        <Button
          variant="primary"
          className="self-end"
          disabled={!dirty || rules.some((r) => r.kind === 'words' && r.words.length === 0)}
          onClick={() =>
            void act({
              tool: 'memberships.moderation.rules.update',
              input: { communityId: community.id, rules },
              done: () => t('portal.moderation.saved'),
              refresh: COMMUNITY_READS,
              onError: (e) => {
                setError(e);
                return true;
              },
            })
          }
          data-testid="rules-save"
        >
          {t('portal.save')}
        </Button>
      </div>
    </Card>
  );
}

function TryRules({ community }: { community: Community }) {
  const { t } = useApp();
  const api = useApi();
  const [text, setText] = useState('');
  const [days, setDays] = useState('0');
  const [answer, setAnswer] = useState<{ held: boolean; rule: string | null; reason: string | null } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const run = async () => {
    setProblem(null);
    try {
      setAnswer(await api.call('memberships.moderation.rules.test', { communityId: community.id, text, joinedDaysAgo: Math.max(0, Number.parseInt(days, 10) || 0) }));
    } catch (caught) {
      setProblem(errorOf(caught).message);
    }
  };
  return (
    <Card title={t('portal.moderation.try')} data-testid="rules-try">
      <form
        className="flex flex-col gap-2 p-3"
        onSubmit={(e) => {
          e.preventDefault();
          void run();
        }}
      >
        <Textarea aria-label={t('portal.moderation.tryText')} placeholder={t('portal.moderation.tryText')} value={text} onChange={(e) => setText(e.target.value)} data-testid="rules-try-text" />
        <div className="flex flex-wrap items-center gap-2">
          <label className="flex items-center gap-2 text-body text-text-secondary">
            {t('portal.moderation.joinedAgo')}
            <Input type="number" min={0} className="w-20" value={days} onChange={(e) => setDays(e.target.value)} />
            {t('portal.moderation.days')}
          </label>
          <Button type="submit" className="ms-auto" disabled={!text.trim()} data-testid="rules-try-run">
            {t('portal.moderation.tryRun')}
          </Button>
        </div>
        {problem ? <Notice tone="danger" title={problem} /> : null}
        {answer ? (
          <Notice tone={answer.held ? 'warning' : 'success'} title={t(answer.held ? 'portal.moderation.wouldHold' : 'portal.moderation.wouldPass')} description={answer.reason ?? undefined} data-testid="rules-try-answer" />
        ) : null}
      </form>
    </Card>
  );
}

interface Report {
  id: string;
  communityId: string | null;
  target: { kind: 'post' | 'member' | 'dm'; id: string };
  reason: string;
  note: string | null;
  status: 'open' | 'dismissed' | 'actioned';
  createdAt: string;
  context: { id: string; from: string; body: string; at: string }[];
  post: { id: string; body: string; authorId: string; status: string } | null;
}

export function ReportsList({ communityId }: { communityId?: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const [status, setStatus] = useState<'open' | 'dismissed' | 'actioned'>('open');
  const list = useToolQuery('memberships.reports.list', { status, ...(communityId ? { communityId } : {}) });
  const decide = (r: Report, action: 'dismiss' | 'hide' | 'ban') =>
    void act({ tool: 'memberships.reports.decide', input: { id: r.id, action }, done: () => t(`portal.report.done.${action}` as MessageKey), refresh: ['memberships.reports.list', 'memberships.posts.list', ...COMMUNITY_READS] });
  return (
    <Card
      title={communityId ? t('portal.part.reports') : <span className="sr-only">{t('portal.part.reports')}</span>}
      data-testid="reports-list"
      actions={
        <Select value={status} onValueChange={(v) => setStatus(v as typeof status)}>
          <SelectTrigger className="h-control-sm w-32" aria-label={t('portal.filter.status')}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {(['open', 'dismissed', 'actioned'] as const).map((s) => (
              <SelectItem key={s} value={s}>
                {t(`portal.report.status.${s}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      }
    >
      {list.data && list.data.reports.length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.report.none')}</p> : null}
      <ul className="flex flex-col">
        {(list.data?.reports ?? []).map((r) => (
          <li key={r.id} className="flex flex-col gap-2 border-b border-border p-3 last:border-b-0" data-testid="report-row">
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone="warning">{t(`portal.report.reason.${r.reason}` as MessageKey)}</Badge>
              <span className="text-small text-text-muted">{t(`portal.report.target.${r.target.kind}` as MessageKey)}</span>
              <span className="text-small text-text-muted">{format.dateTime(new Date(r.createdAt))}</span>
            </div>
            {r.note ? <p className="text-body text-text-secondary">{r.note}</p> : null}
            {r.post ? (
              <blockquote className="rounded-md border border-border bg-surface-subtle p-2 text-body text-text">
                <p className="pb-1 text-small text-text-muted">
                  <ContactName id={r.post.authorId} />
                </p>
                {r.post.body}
              </blockquote>
            ) : null}
            {r.target.kind === 'member' ? (
              <p className="text-body text-text">
                <ContactName id={r.target.id} />
              </p>
            ) : null}
            {r.context.length ? (
              <ul className="flex flex-col gap-1 rounded-md border border-border bg-surface-subtle p-2">
                {r.context.map((m) => (
                  <li key={m.id} className="text-body text-text">
                    <span className="text-small text-text-muted">
                      <ContactName id={m.from} />:{' '}
                    </span>
                    {m.body}
                  </li>
                ))}
              </ul>
            ) : null}
            {r.status === 'open' ? (
              <div className="flex flex-wrap gap-2">
                <Button size="sm" onClick={() => decide(r, 'dismiss')} data-testid="report-dismiss">
                  {t('portal.report.dismiss')}
                </Button>
                {r.target.kind === 'post' ? (
                  <Button size="sm" onClick={() => decide(r, 'hide')} data-testid="report-hide">
                    {t('portal.report.hide')}
                  </Button>
                ) : null}
                {r.communityId ? (
                  <Button size="sm" variant="danger" onClick={() => decide(r, 'ban')} data-testid="report-ban">
                    {t('portal.report.ban')}
                  </Button>
                ) : null}
              </div>
            ) : null}
          </li>
        ))}
      </ul>
    </Card>
  );
}

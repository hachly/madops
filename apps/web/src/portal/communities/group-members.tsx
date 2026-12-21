// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { contactKind } from '../../records/kinds.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';
import type { Community } from '../types.ts';
import { COMMUNITY_READS } from './communities-part.tsx';

const STATUSES = ['active', 'requested', 'left', 'banned', 'declined'] as const;

export function GroupMembersSection({ community }: { community: Community }) {
  const { t, format } = useApp();
  const act = useAct();
  const [status, setStatus] = useState<(typeof STATUSES)[number]>('active');
  const [adding, setAdding] = useState<string | null>(null);
  const list = useToolQuery('memberships.communities.members', { id: community.id, status });
  const leaders = useToolQuery('memberships.leaderboards.get', { communityId: community.id, period: '30d', limit: 10 });
  const decide = (contactId: string, approve: boolean, name: string) =>
    void act({
      tool: 'memberships.join-requests.decide',
      input: { communityId: community.id, contactId, approve },
      done: () => t(approve ? 'portal.group.approved' : 'portal.group.declined', { name }),
      refresh: COMMUNITY_READS,
    });
  return (
    <div className="flex flex-col gap-4" data-testid="group-members">
      <Card
        title={t('portal.community.section.members')}
        actions={
          <Select value={status} onValueChange={(v) => setStatus(v as (typeof STATUSES)[number])}>
            <SelectTrigger className="h-control-sm w-36" aria-label={t('portal.filter.status')} data-testid="group-members-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {STATUSES.map((s) => (
                <SelectItem key={s} value={s}>
                  {t(`portal.group.status.${s}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        }
      >
        {list.data && list.data.members.length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.group.none')}</p> : null}
        <ul className="flex flex-col">
          {(list.data?.members ?? []).map((m) => {
            const name = m.name ?? t('shared.record.unnamed');
            return (
              <li key={m.contactId} className="flex flex-col gap-1 border-b border-border px-3 py-2 last:border-b-0" data-testid="group-member-row">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="min-w-0 flex-1 truncate text-body-medium text-text">{name}</span>
                  {m.joinedAt ? <span className="text-small text-text-muted">{format.date(new Date(m.joinedAt))}</span> : null}
                  {m.status !== status ? <Badge tone={m.status === 'active' ? 'success' : m.status === 'requested' ? 'warning' : 'neutral'}>{t(`portal.group.status.${m.status}` as MessageKey)}</Badge> : null}
                  {m.status === 'requested' ? (
                    <>
                      <Button size="sm" onClick={() => decide(m.contactId, false, name)} data-testid="request-decline">
                        {t('portal.erasure.decline')}
                      </Button>
                      <Button size="sm" variant="primary" onClick={() => decide(m.contactId, true, name)} data-testid="request-approve">
                        {t('portal.attempts.approve')}
                      </Button>
                    </>
                  ) : null}
                  {m.status === 'active' ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => void act({ tool: 'memberships.bans.create', input: { communityId: community.id, contactId: m.contactId }, done: () => t('portal.group.banned', { name }), refresh: COMMUNITY_READS })}
                      data-testid="member-ban"
                    >
                      {t('portal.group.ban')}
                    </Button>
                  ) : null}
                </div>
                {m.answers.map((a, i) => (
                  <p key={i} className="text-small text-text-secondary">
                    <span className="text-text-muted">{a.question}</span> {a.answer}
                  </p>
                ))}
              </li>
            );
          })}
        </ul>
        <div className="flex flex-col gap-2 border-t border-border p-3">
          <div className="flex flex-wrap items-center gap-2">
            <div className="min-w-0 flex-1">
              <RecordPicker kind={contactKind} value={adding} onChange={(id) => setAdding(id)} label={t('portal.contacts.add')} id="group-add" />
            </div>
            <Button
              disabled={!adding}
              onClick={() => {
                if (adding) void act({ tool: 'memberships.join-requests.decide', input: { communityId: community.id, contactId: adding, approve: true }, done: () => t('portal.group.added'), refresh: COMMUNITY_READS });
                setAdding(null);
              }}
              data-testid="group-add"
            >
              {t('portal.group.add')}
            </Button>
          </div>
        </div>
      </Card>
      <Card title={t('portal.group.leaderboard')} data-testid="group-leaderboard">
        {leaders.data && leaders.data.leaders.length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.group.noPoints')}</p> : null}
        <ol className="flex flex-col">
          {(leaders.data?.leaders ?? []).map((l) => (
            <li key={l.contactId} className="flex items-center gap-2 border-b border-border px-3 py-2 last:border-b-0">
              <span className="w-6 font-mono text-mono-small text-text-muted">{l.rank}</span>
              <span className="min-w-0 flex-1 truncate text-body text-text">{l.name ?? t('shared.record.unnamed')}</span>
              <span className="text-small text-text-muted">{t('portal.points.level', { level: l.level })}</span>
              <span className="font-mono text-mono-small text-text">{l.points}</span>
            </li>
          ))}
        </ol>
      </Card>
    </div>
  );
}

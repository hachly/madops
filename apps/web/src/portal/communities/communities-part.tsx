// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, FieldRow, Icon, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { Plus, UsersRound } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadState, useAct } from '../../money/common.tsx';
import { NameDialog } from '../common.tsx';

export const COMMUNITY_READS = ['memberships.communities.list', 'memberships.communities.get', 'memberships.communities.members'] as const;
export const JOIN_POLICIES = ['invite', 'request', 'open'] as const;

export function CommunitiesPart({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const [making, setMaking] = useState(false);
  const [policy, setPolicy] = useState<(typeof JOIN_POLICIES)[number]>('invite');
  const list = useToolQuery('memberships.communities.list', {});
  const create = async ({ name, description }: { name: string; description: string }): Promise<ToolCallError | null> => {
    let refused: ToolCallError | null = null;
    const made = await act({
      tool: 'memberships.communities.create',
      input: { name, joinPolicy: policy, ...(description ? { description } : {}) },
      done: (c) => t('portal.community.made', { name: c.name }),
      refresh: COMMUNITY_READS,
      onError: (e) => {
        refused = e;
        return true;
      },
    });
    if (made) {
      setMaking(false);
      void navigate({ to: '/s/$subAccountId/memberships/communities/$communityId', params: { subAccountId, communityId: made.id } });
    }
    return refused;
  };
  return (
    <div className="flex flex-col gap-3" data-testid="communities-part">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-col">
          <h2 className="sr-only">{t('portal.part.communities')}</h2>
        </div>
        <Button
          variant="primary"
          onClick={() => {
            setPolicy('invite');
            setMaking(true);
          }}
          data-testid="community-new"
        >
          <Icon icon={Plus} size="sm" />
          {t('portal.community.new')}
        </Button>
      </div>
      <ReadState
        query={list}
        empty={(d) => d.communities.length === 0}
        icon={UsersRound}
        emptyTitle={t('portal.communities.empty')}
        emptyAction={
          <Button variant="primary" onClick={() => setMaking(true)}>
            {t('portal.community.new')}
          </Button>
        }
        testId="communities"
      >
        {(d) => (
          <Table data-testid="communities-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('portal.community.name')}</TableHead>
                <TableHead>{t('portal.community.joining')}</TableHead>
                <TableHead>{t('portal.community.listing')}</TableHead>
                <TableHead className="text-end">{t('portal.community.channels')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.communities.map((c) => (
                <TableRow key={c.id} data-testid="community-row">
                  <TableCell>
                    <Link to="/s/$subAccountId/memberships/communities/$communityId" params={{ subAccountId, communityId: c.id }} className="text-body-medium text-text hover:underline">
                      {c.name}
                    </Link>
                    {c.mature ? (
                      <Badge className="ms-2" tone="warning">
                        {t('portal.community.matureBadge')}
                      </Badge>
                    ) : null}
                  </TableCell>
                  <TableCell className="text-body text-text-secondary">{t(`portal.community.join.${c.joinPolicy}` as MessageKey)}</TableCell>
                  <TableCell>
                    <Badge tone={c.listed ? 'success' : 'neutral'}>{t(c.listed ? 'portal.community.listed' : 'portal.community.private')}</Badge>
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{c.channels.length}</Mono>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
      <NameDialog
        open={making}
        title={t('portal.community.new')}
        nameLabel={t('portal.community.name')}
        description={t('portal.course.descriptionLabel')}
        submitLabel={t('portal.create')}
        onClose={() => setMaking(false)}
        onSubmit={create}
        testId="community-new-dialog"
      >
        <FieldRow label={t('portal.community.joining')}>
          <Select value={policy} onValueChange={(v) => setPolicy(v as (typeof JOIN_POLICIES)[number])}>
            <SelectTrigger className="w-full" aria-label={t('portal.community.joining')} data-testid="community-new-policy">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {JOIN_POLICIES.map((p) => (
                <SelectItem key={p} value={p}>
                  {t(`portal.community.join.${p}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
      </NameDialog>
    </div>
  );
}

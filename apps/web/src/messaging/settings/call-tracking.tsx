// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { Ellipsis, Plus, Signpost } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsList, SettingsSection } from '../../settings/section.tsx';
import { numberLabel, type PhoneNumber } from '../phone/types.ts';
import { displayPhone } from '@mados/shared/phone';
import { useWholeList } from '../../shared/pages.tsx';

interface Source {
  id: string;
  name: string;
  numberId: string | null;
  createdAt: string;
}

const READS = ['call-tracking.sources.list', 'phone-numbers.list', 'number-pools.list'] as const;
const NO_NUMBER = 'none';

interface Taken {
  pooled: ReadonlySet<string>;
  serving: ReadonlyMap<string, string>;
}

function SourceDialog({ source, numbers, taken, onClose }: { source: Source | null; numbers: readonly PhoneNumber[]; taken: Taken; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(source?.name ?? '');
  const [numberId, setNumberId] = useState(source?.numberId ?? (source ? NO_NUMBER : ''));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const onError = (refused: ToolCallError) => {
    setError(refused);
    return true;
  };
  const save = async () => {
    setError(null);
    setBusy(true);
    const trimmed = name.trim();
    const done = source
      ? await change({
          tool: 'call-tracking.sources.update',
          input: {
            id: source.id,
            ...(trimmed !== source.name ? { name: trimmed } : {}),
            ...((numberId === NO_NUMBER ? null : numberId) !== source.numberId ? { numberId: numberId === NO_NUMBER ? null : numberId } : {}),
          },
          refresh: READS,
          onError,
          done: (s) => t('messaging.tracking.saved', { name: s.name }),
        })
      : await change({ tool: 'call-tracking.sources.assign', input: { numberId, source: trimmed }, refresh: READS, onError, done: (s) => t('messaging.tracking.added', { name: s.name }) });
    setBusy(false);
    if (done.ok) onClose();
  };
  const busyWith = (n: PhoneNumber): string | null => {
    if (taken.pooled.has(n.id)) return t('messaging.tracking.inPool');
    const serving = taken.serving.get(n.id);
    return serving !== undefined && serving !== source?.name ? t('messaging.tracking.serving', { name: serving }) : null;
  };
  const ready = name.trim().length > 0 && (source !== null || numberId !== '');
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={source ? t('messaging.tracking.edit', { name: source.name }) : t('messaging.tracking.new')} closeLabel={t('shell.close')} data-testid="tracking-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={t('messaging.tracking.refused')} description={error.message} /> : null}
          <FieldRow label={t('messaging.tracking.name')} htmlFor="tracking-name">
            <Input id="tracking-name" autoFocus value={name} placeholder={t('messaging.tracking.namePlaceholder')} onChange={(e) => setName(e.target.value)} data-testid="tracking-name" />
          </FieldRow>
          <FieldRow label={t('messaging.tracking.number')} htmlFor="tracking-number">
            <Select value={numberId} onValueChange={setNumberId}>
              <SelectTrigger id="tracking-number" data-testid="tracking-number">
                <SelectValue placeholder={t('messaging.tracking.chooseNumber')} />
              </SelectTrigger>
              <SelectContent>
                {source ? <SelectItem value={NO_NUMBER}>{t('messaging.tracking.noNumber')}</SelectItem> : null}
                {numbers.map((n) => {
                  const why = busyWith(n);
                  return (
                    <SelectItem key={n.id} value={n.id} disabled={why !== null} data-testid={`tracking-number-${n.number}`}>
                      {numberLabel(n.name, displayPhone(n.number), (name) => `${displayPhone(n.number)} · ${name}`) + (why ? ` (${why})` : '')}
                    </SelectItem>
                  );
                })}
              </SelectContent>
            </Select>
          </FieldRow>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('messaging.tracking.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={busy || !ready} data-testid="tracking-save">
              {source ? t('messaging.tracking.save') : t('messaging.tracking.add')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function CallTrackingSection() {
  const { t, format } = useApp();
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const readOnly = refused !== null;
  const list = useWholeList('call-tracking.sources.list', 'sources', {});
  const numbersRead = useToolQuery('phone-numbers.list', {});
  const pools = useWholeList('number-pools.list', 'pools', {});
  const [editing, setEditing] = useState<Source | 'new' | null>(null);
  const sources = list.data?.sources ?? [];
  const numbers = (numbersRead.data?.numbers ?? []).filter((n) => n.status === 'active' && n.abilities.includes('voice'));
  const numberOf = (id: string | null) => (id === null ? undefined : numbersRead.data?.numbers.find((n) => n.id === id));
  const taken: Taken = {
    pooled: new Set((pools.data?.pools ?? []).flatMap((p) => p.numberIds)),
    serving: new Map(sources.flatMap((s) => (s.numberId ? [[s.numberId, s.name] as const] : []))),
  };

  return (
    <SettingsSection width="form" data-testid="settings-call-tracking">
      <SectionHeader
        title={t('settings.section.call-tracking')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setEditing('new')} data-testid="tracking-new">
            <Icon icon={Plus} size="sm" />
            {t('messaging.tracking.new')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {list.error ? <ReadError error={list.error} onRetry={() => void list.refresh()} /> : null}
      <SettingsList>
      {!list.data && !list.error ? (
        <Skeleton className="m-4 h-16" />
      ) : list.data && sources.length === 0 ? (
        <EmptyState icon={Signpost} title={t('messaging.tracking.empty')} data-testid="tracking-empty" />
      ) : (
        <ul className="flex flex-col divide-y divide-border" aria-label={t('settings.section.call-tracking')}>
          {sources.map((s) => {
            const number = numberOf(s.numberId);
            return (
              <li key={s.id} className="flex min-h-row items-center gap-3 px-4 py-3" data-testid="tracking-row" data-name={s.name}>
                <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                  <span className="truncate text-body-medium text-text">{s.name}</span>
                  <span className="text-small text-text-muted">{t('messaging.tracking.since', { date: format.date(new Date(s.createdAt)) })}</span>
                </span>
                {s.numberId === null ? (
                  <Badge tone="warning">{t('messaging.tracking.noNumber')}</Badge>
                ) : (
                  <Mono className="shrink-0 text-mono-meta text-text-secondary" data-testid="tracking-row-number">
                    {number ? displayPhone(number.number) : t('messaging.tracking.numberGone')}
                  </Mono>
                )}
                <Menu>
                  <MenuTrigger asChild>
                    <Button size="icon-sm" variant="ghost" disabled={readOnly} aria-label={t('messaging.tracking.menu', { name: s.name })} data-testid="tracking-menu">
                      <Icon icon={Ellipsis} size="sm" />
                    </Button>
                  </MenuTrigger>
                  <MenuContent align="end">
                    <MenuItem onSelect={() => setEditing(s)} data-testid="tracking-edit">
                      {t('messaging.tracking.change')}
                    </MenuItem>
                    {s.numberId !== null ? (
                      <MenuItem
                        onSelect={() =>
                          void change({ tool: 'call-tracking.sources.update', input: { id: s.id, numberId: null }, refresh: READS, done: () => t('messaging.tracking.cleared', { name: s.name }) })
                        }
                        data-testid="tracking-clear"
                      >
                        {t('messaging.tracking.clear')}
                      </MenuItem>
                    ) : null}
                  </MenuContent>
                </Menu>
              </li>
            );
          })}
        </ul>
      )}
      </SettingsList>
      {editing ? <SourceDialog key={editing === 'new' ? 'new' : editing.id} source={editing === 'new' ? null : editing} numbers={numbers} taken={taken} onClose={() => setEditing(null)} /> : null}
    </SettingsSection>
  );
}

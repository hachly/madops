// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { dateOf } from '@mados/shared/local-time';
import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { CalendarDays, MoreHorizontal, Plus } from 'lucide-react';
import { useState } from 'react';
import { DateTimeInput } from '../../shared/date-input.tsx';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadState, useAct } from '../../money/common.tsx';
import type { Community, Offer } from '../types.ts';
import { CreateFooter } from '../../shared/create-dialog.tsx';
import { useBusinessZone } from '../../shared/business-zone.ts';
import { fromZonedInput, toZonedInput, dayEnd } from '../../i18n/format.ts';
import { ZonePicker } from '../../shared/zone-picker.tsx';

export interface PortalEvent {
  id: string;
  name: string;
  description: string;
  status: 'scheduled' | 'cancelled';
  communityId: string | null;
  offerId: string | null;
  startsAt: string;
  endsAt: string;
  timeZone: string;
  repeat: { every: 'day' | 'week' | 'month'; until: string | null } | null;
  location: { kind: 'live' } | { kind: 'venue'; venue: string };
  recordingVideoIds: string[];
  next: { startsAt: string; endsAt: string; local: string; joinable: boolean } | null;
}

const EVENT_READS = ['memberships.events.list', 'memberships.live.list'] as const;
const REPEATS = ['none', 'day', 'week', 'month'] as const;

export function EventsPart() {
  const { t, format } = useApp();
  const act = useAct();
  const [cancelled, setCancelled] = useState(false);
  const [editing, setEditing] = useState<PortalEvent | 'new' | null>(null);
  const list = useToolQuery('memberships.events.list', cancelled ? { includeCancelled: true } : {});
  const communities = useToolQuery('memberships.communities.list', {});
  const offers = useToolQuery('memberships.offers.list', {});
  const forWhom = (e: PortalEvent) =>
    e.communityId ? (communities.data?.communities.find((c) => c.id === e.communityId)?.name ?? '…') : e.offerId ? (offers.data?.offers.find((o) => o.id === e.offerId)?.name ?? '…') : '—';
  return (
    <div className="flex flex-col gap-3" data-testid="events-part">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-col">
          <h2 className="sr-only">{t('portal.part.events')}</h2>
        </div>
        <Button variant="primary" onClick={() => setEditing('new')} data-testid="event-new">
          <Icon icon={Plus} size="sm" />
          {t('portal.event.new')}
        </Button>
      </div>
      <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('portal.filters')}>
        <Select value={cancelled ? 'all' : 'scheduled'} onValueChange={(v) => setCancelled(v === 'all')}>
          <SelectTrigger className="w-44" aria-label={t('portal.filter.status')}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="scheduled">{t('portal.event.scheduledOnly')}</SelectItem>
            <SelectItem value="all">{t('portal.event.withCancelled')}</SelectItem>
          </SelectContent>
        </Select>
      </div>
      <ReadState
        query={list}
        empty={(d) => d.events.length === 0}
        icon={CalendarDays}
        emptyTitle={t('portal.events.empty')}
        emptyAction={
          <Button variant="primary" onClick={() => setEditing('new')}>
            {t('portal.event.new')}
          </Button>
        }
        testId="events"
      >
        {(d) => (
          <Table phone={[1, 2, 5]} data-testid="events-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('portal.event.name')}</TableHead>
                <TableHead>{t('portal.event.next')}</TableHead>
                <TableHead>{t('portal.event.for')}</TableHead>
                <TableHead>{t('portal.event.place')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('portal.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.events.map((e) => (
                <TableRow key={e.id} data-testid="event-row">
                  <TableCell>
                    <button type="button" className="text-start text-body-medium text-text hover:underline" onClick={() => setEditing(e)}>
                      {e.name}
                    </button>
                    {e.status === 'cancelled' ? (
                      <Badge className="ms-2" tone="neutral">
                        {t('portal.event.cancelledBadge')}
                      </Badge>
                    ) : null}
                    {e.repeat ? <p className="text-small text-text-muted">{t(`portal.event.repeat.${e.repeat.every}` as MessageKey)}</p> : null}
                  </TableCell>
                  <TableCell className="text-body text-text-secondary">{e.next ? format.dateTime(new Date(e.next.startsAt)) : format.dateTime(new Date(e.startsAt))}</TableCell>
                  <TableCell className="text-body text-text-secondary">{forWhom(e)}</TableCell>
                  <TableCell className="text-body text-text-secondary">{e.location.kind === 'live' ? t('portal.event.live') : e.location.venue}</TableCell>
                  <TableCell className="text-end">
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('portal.event.actions', { name: e.name })}>
                          <Icon icon={MoreHorizontal} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem onSelect={() => setEditing(e)}>{t('portal.edit')}</MenuItem>
                        {e.status === 'scheduled' && e.location.kind === 'live' ? (
                          <MenuItem onSelect={() => void act({ tool: 'memberships.live.start', input: { title: e.name, eventId: e.id }, done: () => t('portal.live.started', { name: e.name }), refresh: EVENT_READS, undoable: false })}>
                            {t('portal.live.goLive')}
                          </MenuItem>
                        ) : null}
                        {e.status === 'scheduled' && e.repeat && e.next ? (
                          <MenuItem onSelect={() => void act({ tool: 'memberships.events.cancel', input: { id: e.id, occurrence: e.next?.startsAt }, done: () => t('portal.event.occurrenceCancelled'), refresh: EVENT_READS })}>
                            {t('portal.event.cancelNext')}
                          </MenuItem>
                        ) : null}
                        {e.status === 'scheduled' ? (
                          <MenuItem onSelect={() => void act({ tool: 'memberships.events.cancel', input: { id: e.id }, done: () => t('portal.event.cancelled', { name: e.name }), refresh: EVENT_READS })}>{t('portal.event.cancel')}</MenuItem>
                        ) : null}
                      </MenuContent>
                    </Menu>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
      <EventDialog event={editing} communities={communities.data?.communities ?? []} offers={offers.data?.offers ?? []} onClose={() => setEditing(null)} />
    </div>
  );
}

const NONE = 'none';
const HOUR_MS = 3_600_000;

function EventDialog({ event, communities, offers, onClose }: { event: PortalEvent | 'new' | null; communities: readonly Community[]; offers: readonly Offer[]; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const { zone: businessZone } = useBusinessZone();
  const existing = event !== null && event !== 'new' ? event : null;
  const [seen, setSeen] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [audience, setAudience] = useState(NONE);
  const [startsAt, setStartsAt] = useState<string | null>(null);
  const [endsAt, setEndsAt] = useState<string | null>(null);
  const [length, setLength] = useState(HOUR_MS);
  const [timeZone, setTimeZone] = useState(businessZone);
  const [repeat, setRepeat] = useState<(typeof REPEATS)[number]>('none');
  const [until, setUntil] = useState('');
  const [where, setWhere] = useState<'live' | 'venue'>('live');
  const [venue, setVenue] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const stamp = event === null ? null : (existing?.id ?? 'new');
  if (stamp !== seen) {
    setSeen(stamp);
    const start = existing?.startsAt ?? new Date(Math.ceil(Date.now() / 3_600_000) * 3_600_000 + 86_400_000).toISOString();
    setName(existing?.name ?? '');
    setDescription(existing?.description ?? '');
    setAudience(existing?.communityId ? `community:${existing.communityId}` : existing?.offerId ? `offer:${existing.offerId}` : (communities[0] ? `community:${communities[0].id}` : NONE));
    const zone = existing?.timeZone ?? businessZone;
    setStartsAt(start);
    const lasts = existing ? Date.parse(existing.endsAt) - Date.parse(existing.startsAt) : HOUR_MS;
    setLength(lasts);
    setEndsAt(new Date(Date.parse(start) + lasts).toISOString());
    setTimeZone(zone);
    setRepeat(existing?.repeat?.every ?? 'none');
    setUntil(existing?.repeat?.until ? dateOf(Date.parse(existing.repeat.until), zone) : '');
    setWhere(existing?.location.kind ?? 'live');
    setVenue(existing?.location.kind === 'venue' ? existing.location.venue : '');
    setError(null);
  }
  const moveStart = (at: string | null) => {
    setStartsAt(at);
    if (at) setEndsAt(new Date(Date.parse(at) + length).toISOString());
  };
  const moveEnd = (at: string | null) => {
    setEndsAt(at);
    const lasts = Date.parse(at ?? '') - Date.parse(startsAt ?? '');
    if (lasts > 0) setLength(lasts);
  };
  const moveZone = (next: string) => {
    const sameClock = (at: string | null) => at && fromZonedInput(toZonedInput(at, timeZone), next);
    setStartsAt(sameClock);
    setEndsAt(sameClock);
    setTimeZone(next);
  };
  const save = async () => {
    const location: ToolInput<'memberships.events.create'>['location'] = where === 'live' ? { kind: 'live' } : { kind: 'venue', venue: venue.trim() };
    const shared = {
      name: name.trim(),
      description: description.trim(),
      startsAt: startsAt ?? '',
      endsAt: endsAt ?? '',
      timeZone,
      location,
    };
    const repeatValue = repeat === 'none' ? null : { every: repeat, until: dayEnd(until, timeZone) };
    const [kind, id] = audience.split(':');
    const done = await act({
      tool: existing ? 'memberships.events.update' : 'memberships.events.create',
      input: existing
        ? { id: existing.id, ...shared, repeat: repeatValue }
        : { ...shared, ...(repeatValue ? { repeat: repeatValue } : {}), ...(kind === 'community' && id ? { communityId: id } : kind === 'offer' && id ? { offerId: id } : {}) },
      done: (e) => t(existing ? 'portal.event.saved' : 'portal.event.made', { name: e.name }),
      refresh: EVENT_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open={event !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={existing ? t('portal.event.edit', { name: existing.name }) : t('portal.event.new')} closeLabel={t('shell.close')} data-testid="event-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error?.beyond('timeZone', 'endsAt') ? <Notice tone="danger" title={t('portal.refused')} description={error.beyond('timeZone', 'endsAt')} /> : null}
          <FieldRow label={t('portal.event.name')} htmlFor="event-name">
            <Input id="event-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="event-name" />
          </FieldRow>
          {!existing ? (
            <FieldRow label={t('portal.event.for')}>
              <Select value={audience} onValueChange={setAudience}>
                <SelectTrigger className="w-full" aria-label={t('portal.event.for')} data-testid="event-for">
                  <SelectValue placeholder={t('portal.event.pickFor')} />
                </SelectTrigger>
                <SelectContent>
                  {communities.map((c) => (
                    <SelectItem key={c.id} value={`community:${c.id}`}>
                      {t('portal.event.forGroup', { name: c.name })}
                    </SelectItem>
                  ))}
                  {offers.map((o) => (
                    <SelectItem key={o.id} value={`offer:${o.id}`}>
                      {t('portal.event.forOffer', { name: o.name })}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
          ) : null}
          <FieldRow label={t('portal.event.starts')} htmlFor="event-start">
            <DateTimeInput id="event-start" zone={timeZone} note={false} value={startsAt} onChange={moveStart} data-testid="event-start" />
          </FieldRow>
          <FieldRow label={t('portal.event.ends')} htmlFor="event-end" error={error?.fieldMessage('endsAt') ?? null}>
            <DateTimeInput id="event-end" zone={timeZone} note={false} value={endsAt} onChange={moveEnd} data-testid="event-end" />
          </FieldRow>
          <FieldRow label={t('portal.event.timeZone')} htmlFor="event-zone" error={error?.fieldMessage('timeZone') ?? null}>
            <ZonePicker id="event-zone" value={timeZone} onChange={moveZone} label={t('portal.event.timeZone')} testId="event-zone" />
          </FieldRow>
          <FieldRow label={t('portal.event.repeats')}>
            <div className="flex flex-wrap gap-2">
              <Select value={repeat} onValueChange={(v) => setRepeat(v as (typeof REPEATS)[number])}>
                <SelectTrigger className="w-40" aria-label={t('portal.event.repeats')} data-testid="event-repeat">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {REPEATS.map((r) => (
                    <SelectItem key={r} value={r}>
                      {t(`portal.event.repeat.${r}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              {repeat !== 'none' ? <Input type="date" className="w-40" aria-label={t('portal.event.until')} value={until} onChange={(e) => setUntil(e.target.value)} /> : null}
            </div>
          </FieldRow>
          <FieldRow label={t('portal.event.place')}>
            <div className="flex flex-col gap-2">
              <Select value={where} onValueChange={(v) => setWhere(v as 'live' | 'venue')}>
                <SelectTrigger className="w-full" aria-label={t('portal.event.place')} data-testid="event-place">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="live">{t('portal.event.live')}</SelectItem>
                  <SelectItem value="venue">{t('portal.event.venue')}</SelectItem>
                </SelectContent>
              </Select>
              {where === 'venue' ? <Input aria-label={t('portal.event.venue')} placeholder={t('portal.event.venuePlaceholder')} value={venue} onChange={(e) => setVenue(e.target.value)} /> : null}
            </div>
          </FieldRow>
          <FieldRow label={t('portal.course.descriptionLabel')} htmlFor="event-description">
            <Textarea id="event-description" value={description} onChange={(e) => setDescription(e.target.value)} />
          </FieldRow>
          <CreateFooter onCancel={onClose} action={t('portal.save')} disabled={!name.trim() || !startsAt || !endsAt || (!existing && audience === NONE) || (where === 'venue' && !venue.trim())} testId="event-save" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Textarea, cn } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { ChevronLeft, MessageSquare, MoreHorizontal } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { ReportDialog, type ReportReason } from './community.tsx';
import { MemberRead, MemberTitle, PersonLine, PortalLink, useMe, useShownName, type Shown } from './parts.tsx';

interface Dm {
  id: string;
  from: { kind: 'member' | 'user'; id: string; name: string | null };
  to: string;
  toName: string | null;
  body: string;
  at: string;
}

const known = new Map<string, string | null>();

export function rememberName(contactId: string, name: string | null): void {
  known.set(contactId, name);
}

function otherOf(dm: Dm, me: string): Shown {
  return dm.from.kind === 'member' && dm.from.id === me ? { kind: 'member', id: dm.to, name: dm.toName } : dm.from;
}

export function Bubble({ mine, body, sub, testId, children }: { mine: boolean; body: string; sub: string; testId: string; children?: ReactNode }) {
  return (
    <li className={cn('flex max-w-80 flex-col gap-0.5 sm:max-w-120', mine ? 'self-end items-end' : 'self-start items-start')} data-testid={testId}>
      <div className={cn('flex max-w-full items-start gap-1 rounded-lg px-3 py-2', mine ? 'bg-accent-soft text-text' : 'border border-border bg-surface text-text')}>
        <p className="min-w-0 whitespace-pre-wrap break-words text-body">{body}</p>
        {children}
      </div>
      <span className="text-caption text-text-muted">{sub}</span>
    </li>
  );
}

export function WriteBar({ onSend, testId }: { onSend: (body: string) => Promise<unknown>; testId: string }) {
  const { t } = useApp();
  const [body, setBody] = useState('');
  const [busy, setBusy] = useState(false);
  return (
    <form
      className="sticky bottom-16 flex items-end gap-2 rounded-md border border-border bg-surface p-2 md:bottom-0"
      onSubmit={(e) => {
        e.preventDefault();
        setBusy(true);
        void onSend(body.trim())
          .then((done) => (done ? setBody('') : undefined))
          .finally(() => setBusy(false));
      }}
    >
      <Textarea className="min-h-0 flex-1" rows={2} aria-label={t('portal.m.dm.write')} placeholder={t('portal.m.dm.write')} value={body} onChange={(e) => setBody(e.target.value)} data-testid={`${testId}-body`} />
      <Button type="submit" variant="primary" disabled={!body.trim() || busy} data-testid={`${testId}-send`}>
        {t('portal.m.dm.send')}
      </Button>
    </form>
  );
}

export function MemberMessagesScreen() {
  const { t, format } = useApp();
  const me = useMe();
  const list = useToolQuery('memberships.dms.list', {});
  return (
    <div className="flex flex-col gap-4" data-testid="member-messages">
      <PortalLink to="communities" className="-ms-1 inline-flex items-center gap-1 self-start rounded-sm px-1 text-body text-text-muted hover:text-text">
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('portal.portalPart.communities')}
      </PortalLink>
      <MemberTitle title={t('portal.m.g.messages')} />
      <MemberRead query={list} empty={(d) => d.messages.length === 0} icon={MessageSquare} emptyTitle={t('portal.m.dm.none')}>
        {(d) => (
          <Card>
            <ul className="flex flex-col">
              {[...d.messages].reverse().map((m) => {
                const other = otherOf(m, me);
                return (
                  <li key={m.id} className="border-b border-border last:border-b-0">
                    <PortalLink to={`messages/${other.id}`} className="flex items-center gap-3 p-4 hover:bg-hover" testId="member-thread">
                      <span className="min-w-0 flex-1">
                        <PersonLine who={other} sub={<span className="line-clamp-1">{m.body}</span>} />
                      </span>
                      <span className="shrink-0 text-small text-text-muted">{format.dateTime(new Date(m.at))}</span>
                    </PortalLink>
                  </li>
                );
              })}
            </ul>
          </Card>
        )}
      </MemberRead>
    </div>
  );
}

export function MemberThreadScreen() {
  const { t, format } = useApp();
  const act = useAct();
  const me = useMe();
  const shown = useShownName();
  const { contactId = '' } = useParams({ strict: false });
  const list = useToolQuery('memberships.dms.list', { withContactId: contactId });
  const [reporting, setReporting] = useState<string | null>(null);
  const [reason, setReason] = useState<ReportReason>('harassment');
  const [note, setNote] = useState('');
  const end = useRef<HTMLDivElement>(null);
  const messages = list.data?.messages ?? [];
  const first = messages[0];
  const other: Shown = first ? otherOf(first, me) : { kind: 'member', id: contactId, name: known.get(contactId) ?? null };
  const answerable = other.kind === 'member';
  useEffect(() => {
    end.current?.scrollIntoView({ block: 'end' });
  }, [messages.length]);
  const send = (body: string) => act({ tool: 'memberships.dms.send', input: { toContactId: contactId, body }, done: () => t('portal.m.dm.sent'), refresh: ['memberships.dms.list'], undoable: false });
  return (
    <div className="flex flex-col gap-4" data-testid="member-thread-page">
      <PortalLink to="messages" className="-ms-1 inline-flex items-center gap-1 self-start rounded-sm px-1 text-body text-text-muted hover:text-text">
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('portal.m.g.messages')}
      </PortalLink>
      <MemberTitle title={shown(other)} />
      <MemberRead query={list} empty={() => false} icon={MessageSquare} emptyTitle="">
        {() => (
          <ol className="flex flex-col gap-2" data-testid="member-thread-messages">
            {messages.map((m) => {
              const mine = m.from.kind === 'member' && m.from.id === me;
              return (
                <Bubble key={m.id} mine={mine} body={m.body} sub={format.dateTime(new Date(m.at))} testId="member-dm">
                  {mine ? null : (
                    <Menu>
                      <MenuTrigger asChild>
                        <Button variant="ghost" size="icon" className="-me-2 -mt-1" aria-label={t('portal.m.g.postMenu')}>
                          <Icon icon={MoreHorizontal} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem onSelect={() => setReporting(m.id)} data-testid="member-dm-report">
                          {t('portal.m.g.report')}
                        </MenuItem>
                      </MenuContent>
                    </Menu>
                  )}
                </Bubble>
              );
            })}
            <div ref={end} />
          </ol>
        )}
      </MemberRead>
      {answerable ? (
        <WriteBar onSend={send} testId="member-dm" />
      ) : (
        <p className="text-small text-text-muted">{t('portal.m.dm.fromHost')}</p>
      )}
      <ReportDialog
        open={reporting !== null}
        onClose={() => setReporting(null)}
        reason={reason}
        setReason={setReason}
        note={note}
        setNote={setNote}
        onSend={() => {
          if (reporting === null) return;
          void act({ tool: 'memberships.reports.create', input: { dmId: reporting, reason, ...(note.trim() ? { note: note.trim() } : {}) }, done: () => t('portal.m.g.reported'), refresh: [], undoable: false }).then((done) => {
            if (done) setReporting(null);
          });
        }}
      />
    </div>
  );
}

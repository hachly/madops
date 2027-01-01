// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, FieldRowsStacked, Icon, Input, Textarea } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ChevronLeft, LifeBuoy } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { Bubble, WriteBar } from './messages.tsx';
import { MemberRead, MemberTitle, PortalLink, useHome, usePortalHref } from './parts.tsx';

type Ticket = ToolOutput<'portal-tickets.get'>;

function StatusBadge({ status }: { status: Ticket['status'] }) {
  const { t } = useApp();
  return <Badge tone={status === 'waiting' ? 'accent' : status === 'open' ? 'neutral' : 'success'}>{t(`portal.m.help.status.${status}` as MessageKey)}</Badge>;
}

export function MemberTicketsScreen() {
  const { t, format } = useApp();
  const list = useToolQuery('portal-tickets.list', {});
  const [writing, setWriting] = useState(false);
  const any = (list.data?.tickets.length ?? 0) > 0;
  return (
    <div className="flex flex-col gap-4" data-testid="member-tickets">
      <MemberTitle
        title={t('portal.m.help.title')}
        actions={
          any && !writing ? (
            <Button variant="primary" onClick={() => setWriting(true)} data-testid="member-ticket-new">
              {t('portal.m.help.new')}
            </Button>
          ) : null
        }
      />
      <MemberRead query={list} empty={() => false} icon={LifeBuoy} emptyTitle="">
        {(d) => (
          <>
            {writing || !any ? <NewTicket /> : null}
            {any ? (
              <Card title={t('portal.m.help.yours')}>
                <ul className="flex flex-col">
                  {d.tickets.map((ticket) => {
                    const last = ticket.messages.at(-1);
                    return (
                      <li key={ticket.id} className="border-b border-border last:border-b-0">
                        <PortalLink to={`tickets/${ticket.id}`} className="flex items-start gap-3 p-4 hover:bg-hover" testId="member-ticket">
                          <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                            <span className="truncate text-body-medium text-text">{ticket.subject}</span>
                            {last ? <span className="line-clamp-1 text-body text-text-muted">{last.body}</span> : null}
                            <span className="text-small text-text-muted">{format.dateTime(new Date(last?.at ?? ticket.createdAt))}</span>
                          </span>
                          <StatusBadge status={ticket.status} />
                        </PortalLink>
                      </li>
                    );
                  })}
                </ul>
              </Card>
            ) : null}
          </>
        )}
      </MemberRead>
    </div>
  );
}

function NewTicket() {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const href = usePortalHref();
  const [subject, setSubject] = useState('');
  const [body, setBody] = useState('');
  const [asked, setAsked] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setAsked(subject.trim()), 300);
    return () => clearTimeout(timer);
  }, [subject]);
  const articles = useToolQuery('help-articles.search', asked.length > 2 ? { query: asked, limit: 3 } : null).data?.articles.filter((a) => a.url) ?? [];
  const send = async () => {
    setBusy(true);
    const ticket = await act({ tool: 'portal-tickets.create', input: { subject: subject.trim(), body: body.trim() }, done: () => t('portal.m.help.sent'), refresh: ['portal-tickets.list'], undoable: false });
    setBusy(false);
    if (ticket) void navigate({ href: href(`tickets/${ticket.id}`) });
  };
  return (
    <Card title={t('portal.m.help.new')}>
      <form
        className="flex flex-col gap-4 p-4"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        <FieldRowsStacked.Provider value={true}>
          <FieldRow label={t('portal.m.help.subject')} htmlFor="ticket-subject">
            <Input id="ticket-subject" maxLength={200} value={subject} onChange={(e) => setSubject(e.target.value)} data-testid="member-ticket-subject" />
          </FieldRow>
          {articles.length ? (
            <div className="flex flex-col gap-1" data-testid="member-ticket-articles">
              <span className="text-small text-text-muted">{t('portal.m.help.articles')}</span>
              {articles.map((a) => (
                <a key={a.id} href={a.url ?? ''} target="_blank" rel="noopener" className="text-body text-text-accent underline">
                  {a.title}
                </a>
              ))}
            </div>
          ) : null}
          <FieldRow label={t('portal.m.help.message')} htmlFor="ticket-body">
            <Textarea id="ticket-body" rows={5} value={body} onChange={(e) => setBody(e.target.value)} data-testid="member-ticket-body" />
          </FieldRow>
        </FieldRowsStacked.Provider>
        <Button type="submit" variant="primary" className="self-end" disabled={!subject.trim() || !body.trim() || busy} data-testid="member-ticket-send">
          {t('portal.m.dm.send')}
        </Button>
      </form>
    </Card>
  );
}

export function MemberTicketScreen() {
  const { t, format } = useApp();
  const act = useAct();
  const { ticketId = '' } = useParams({ strict: false });
  const ticket = useToolQuery('portal-tickets.get', { id: ticketId });
  const business = useHome().data?.portal.name;
  const end = useRef<HTMLDivElement>(null);
  const count = ticket.data?.messages.length ?? 0;
  useEffect(() => {
    end.current?.scrollIntoView({ block: 'end' });
  }, [count]);
  const reply = (body: string) => act({ tool: 'portal-tickets.reply', input: { id: ticketId, body }, done: () => t('portal.m.dm.sent'), refresh: ['portal-tickets.get', 'portal-tickets.list'], undoable: false });
  return (
    <div className="flex flex-col gap-4" data-testid="member-ticket-page">
      <PortalLink to="tickets" className="-ms-1 inline-flex items-center gap-1 self-start rounded-sm px-1 text-body text-text-muted hover:text-text">
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('portal.m.help.title')}
      </PortalLink>
      <MemberRead query={ticket} empty={() => false} icon={LifeBuoy} emptyTitle="">
        {(d) => (
          <>
            <MemberTitle title={d.subject} actions={<StatusBadge status={d.status} />} />
            <ol className="flex flex-col gap-2">
              {d.messages.map((m) => {
                const at = format.dateTime(new Date(m.at));
                return <Bubble key={m.id} mine={m.direction === 'inbound'} body={m.body} sub={m.direction === 'outbound' && business ? `${business} · ${at}` : at} testId="member-ticket-message" />;
              })}
              <div ref={end} />
            </ol>
            <WriteBar onSend={reply} testId="member-ticket-reply" />
          </>
        )}
      </MemberRead>
    </div>
  );
}

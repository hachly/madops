// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, ChoiceCards, Dialog, DialogContent, FieldRow, Notice, Skeleton } from '@mados/ui';
import { CircleSlash, Plug, Unplug, UserRound, Users } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { noteDisconnected } from '../api/session.ts';
import type { ToolName, ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { useUndo } from '../shared/act.tsx';
import { PeoplePicker, PersonPicker, usePeople } from '../shared/people.tsx';
import { useToast } from '../shell/toasts.tsx';
import { errorOf, FormDialog } from './parts.tsx';
import { useDisconnectWords } from './sso-settings.tsx';

type Holdings = ToolOutput<'users.holdings'>['holdings'];
type NotFree = ToolOutput<'users.hand-over'>['notFree'];
type To = 'one' | 'several' | 'nobody';
type SignIns = { host: string; emailDomains: string[] }[];

const REFRESH: readonly ToolName[] = ['users.list', 'auth.sso.list', 'needs-attention.list', 'users.holdings', 'contacts.list', 'companies.list', 'opportunities.list', 'tasks.list', 'conversations.list', 'conversations.get', 'tickets.list', 'conversations.manual-actions.list', 'calendars.bookings.list', 'phone-numbers.list'];
const NAMED = ['contact', 'company', 'opportunity', 'task', 'conversation', 'ticket', 'manual-action', 'booking', 'phone-number'] as const;

function useHoldingWords() {
  const { t, format } = useApp();
  return (holdings: Holdings) => {
    const counts = new Map(holdings.map((h) => [h.kind, h.count]));
    const others = holdings.filter((h) => !NAMED.some((kind) => kind === h.kind)).reduce((sum, h) => sum + h.count, 0);
    return format.list([
      ...NAMED.flatMap((kind) => (counts.get(kind) ? [t(`team.leaves.${kind}`, { count: counts.get(kind) ?? 0 })] : [])),
      ...(others ? [t('team.leaves.other', { count: others })] : []),
    ]);
  };
}

export function signInsOf(user: { companySignIns?: SignIns | undefined } | null | undefined) {
  const made = user?.companySignIns ?? [];
  return { host: made.map((c) => c.host).join(', '), domains: [...new Set(made.flatMap((c) => c.emailDomains))] };
}

export function LeavingDialog({ user, onClose }: { user: { id: string; name: string; status: 'active' | 'removed'; companySignIns?: SignIns | undefined } | null; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const undo = useUndo();
  const words = useHoldingWords();
  const holdings = useToolQuery('users.holdings', user ? { userId: user.id } : null);
  const [to, setTo] = useState<To>('one');
  const [one, setOne] = useState<string | null>(null);
  const [several, setSeveral] = useState<string[]>([]);
  const [signIn, setSignIn] = useState<'disconnect' | 'keep'>('disconnect');
  const disconnectWords = useDisconnectWords();
  const [clashes, setClashes] = useState<NotFree | null>(null);
  const { byId } = usePeople(clashes ? 'all' : 'none');
  const [seen, setSeen] = useState(user);
  if (user !== seen) {
    setSeen(user);
    setTo('one');
    setOne(null);
    setSeveral([]);
    setSignIn('disconnect');
    setClashes(null);
  }
  const held = holdings.data?.holdings ?? [];
  const something = held.length > 0;
  const own = user?.status === 'active' ? (holdings.data?.connections ?? []) : [];
  const mailboxes = own.filter((c) => c.kind === 'email-mailbox');
  const shared = mailboxes.filter((c) => c.shared);
  const calendars = own.length - mailboxes.length;
  const name = user?.name ?? '';
  const removing = user?.status === 'active';
  const connected = removing && user.companySignIns !== undefined ? signInsOf(user) : null;
  const toUserIds = to === 'one' ? (one ? [one] : []) : to === 'several' ? several : [];
  const ready = holdings.data !== undefined && (something ? to === 'nobody' || toUserIds.length > 0 : removing);

  const done = removing ? t('team.removedDone', { name }) : t('team.leaves.given', { name });

  const send = async () => {
    if (!user) return null;
    try {
      const { data, entryId } = removing ? await api.change('users.remove', { userId: user.id, ...(something ? { toUserIds } : {}), ...(connected ? { companySignIn: signIn } : {}) }) : await api.change('users.hand-over', { userId: user.id, toUserIds });
      if (connected && signIn === 'disconnect') noteDisconnected(connected);
      api.cache.invalidate(...REFRESH);
      toast({ message: done, ...(entryId ? { actionLabel: t('records.undo'), onAction: () => void undo([entryId], REFRESH, removing ? 'users.remove' : 'users.hand-over') } : {}) });
      if (data.notFree?.length) setClashes(data.notFree);
      else onClose();
      return null;
    } catch (caught) {
      return caught instanceof ToolCallError ? caught : errorOf(caught);
    }
  };

  if (clashes) {
    return (
      <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
        <DialogContent title={done} closeLabel={t('shell.close')} data-testid="user-leaving">
          <Notice
            tone="warning"
            title={t('team.leaves.clash', { count: clashes.length })}
            description={clashes.map((c) => (
              <span key={c.bookingId} className="block">
                {t('team.leaves.clashOne', { person: byId(c.userId)?.name ?? '', what: c.name, when: c.when })}
              </span>
            ))}
            data-testid="leaving-clashes"
          />
          <Button variant="primary" className="self-end" onClick={onClose}>
            {t('team.leaves.done')}
          </Button>
        </DialogContent>
      </Dialog>
    );
  }
  return (
    <FormDialog
      open={user !== null}
      onClose={onClose}
      testId="user-leaving"
      title={removing ? t('team.removeTitle', { name }) : t('team.leaves.giveTitle', { name })}
      {...(something ? { description: t('team.leaves.has', { name, things: words(held) }) } : {})}
      submit={removing ? t('team.remove') : t('team.leaves.give')}
      tone={removing ? 'danger' : 'primary'}
      disabled={!ready}
      fields={['toUserIds']}
      keepOpen
      onSubmit={send}
    >
      {(error) => (
        <>
          {connected ? (
            <FieldRow label={t('team.connectedSignIn', { name, hosts: connected.host })}>
              <ChoiceCards
                rows
                label={t('settings.section.sso')}
                value={signIn}
                onValueChange={(next) => setSignIn(next === 'keep' ? 'keep' : 'disconnect')}
                itemTestId={(value) => `sign-in-${value}`}
                options={[
                  { value: 'disconnect', icon: Unplug, title: t('team.disconnectSignIn'), description: disconnectWords(connected.domains) },
                  { value: 'keep', icon: Plug, title: t('sso.keep'), description: t('team.keepSignInHint') },
                ]}
              />
            </FieldRow>
          ) : null}
          {own.length > 0 ? (
            <Notice
              tone="info"
              title={
                mailboxes.length > 0
                  ? `${t('team.leaves.mailboxes', { count: mailboxes.length })}: ${[
                      ...(mailboxes.length > shared.length ? [t('team.leaves.private', { count: mailboxes.length - shared.length })] : []),
                      ...(shared.length > 0 ? [t('team.leaves.shared', { count: shared.length })] : []),
                    ].join(', ')}`
                  : t('team.leaves.calendars', { count: calendars })
              }
              description={
                mailboxes.length === 0 || (shared.length === 0 && calendars === 0) ? null : <>
                  {shared.length > 0 ? <span className="block">{t('team.leaves.sharedNames', { names: format.list(shared.map((c) => (api.accountScope ? `${c.name} (${c.subAccount})` : (c.name ?? '')))) })}</span> : null}
                  {mailboxes.length > 0 && calendars > 0 ? <span className="block">{t('team.leaves.calendars', { count: calendars })}</span> : null}
                </>
              }
              data-testid="leaving-connections"
            />
          ) : null}
          {holdings.loading ? (
            <Skeleton className="h-24 w-full" />
          ) : holdings.error ? (
            <Notice tone="danger" title={holdings.error.message} />
          ) : something ? (
            <FieldRow label={t('team.leaves.who')} error={error?.fieldMessage('toUserIds') ?? null}>
              <div className="flex flex-col gap-3">
                <ChoiceCards
                  rows
                  label={t('team.leaves.who')}
                  value={to}
                  onValueChange={(next) => setTo(next as To)}
                  itemTestId={(value) => `leaving-${value}`}
                  options={[
                    { value: 'one', icon: UserRound, title: t('team.leaves.one') },
                    { value: 'several', icon: Users, title: t('team.leaves.several') },
                    { value: 'nobody', icon: CircleSlash, title: t('team.leaves.nobody') },
                  ]}
                />
                {to === 'one' ? <PersonPicker label={t('team.leaves.one')} value={one} exclude={[user?.id ?? '']} onChange={setOne} /> : null}
                {to === 'several' ? <PeoplePicker label={t('team.leaves.several')} value={several} exclude={[user?.id ?? '']} onChange={setSeveral} /> : null}
              </div>
            </FieldRow>
          ) : removing ? null : (
            <p>{t('team.leaves.nothing', { name })}</p>
          )}
        </>
      )}
    </FormDialog>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, Dialog, DialogContent, FieldRow, Icon, Label, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { MoreHorizontal, UserPlus, Users } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactName, ReadState, useAct } from '../../money/common.tsx';
import { ContactsPicker } from '../contacts-picker.tsx';
import { MEMBER_READS, type Member, type MemberStatus, type Offer } from '../types.ts';

const ALL = 'all';
const STATUSES: readonly MemberStatus[] = ['invited', 'active', 'removed'];

export const MEMBER_TONE: Record<MemberStatus, 'neutral' | 'success' | 'warning' | 'danger'> = { invited: 'warning', active: 'success', removed: 'neutral', deleted: 'neutral' };

export function MembersPart({ subAccountId }: { subAccountId: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const [status, setStatus] = useState<MemberStatus | typeof ALL>(ALL);
  const [offerId, setOfferId] = useState<string>(ALL);
  const [inviting, setInviting] = useState(false);
  const [removing, setRemoving] = useState<Member | null>(null);
  const offers = useToolQuery('memberships.offers.list', {});
  const list = useToolQuery('memberships.members.list', { ...(status === ALL ? {} : { status }), ...(offerId === ALL ? {} : { offerId }) });
  const open = (contactId: string) => void navigate({ to: '/s/$subAccountId/memberships/members/$contactId', params: { subAccountId, contactId } });
  return (
    <div className="flex flex-col gap-3" data-testid="members-part">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-col">
          <h2 className="sr-only">{t('portal.part.members')}</h2>
        </div>
        <Button variant="primary" onClick={() => setInviting(true)} data-testid="member-invite">
          <Icon icon={UserPlus} size="sm" />
          {t('portal.member.invite')}
        </Button>
      </div>
      <DeletionRequests />
      <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('portal.filters')}>
        <Select value={status} onValueChange={(v) => setStatus(STATUSES.find((s) => s === v) ?? ALL)}>
          <SelectTrigger className="w-40" aria-label={t('portal.filter.status')} data-testid="members-status">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('portal.members.current')}</SelectItem>
            {STATUSES.map((s) => (
              <SelectItem key={s} value={s}>
                {t(`portal.member.status.${s}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={offerId} onValueChange={setOfferId}>
          <SelectTrigger className="w-52" aria-label={t('portal.members.byOffer')}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('portal.members.anyOffer')}</SelectItem>
            {(offers.data?.offers ?? []).map((o) => (
              <SelectItem key={o.id} value={o.id}>
                {o.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      <ReadState
        query={list}
        empty={(d) => d.members.length === 0}
        icon={Users}
        emptyTitle={t('portal.members.empty')}
        emptyAction={
          <Button variant="primary" onClick={() => setInviting(true)}>
            {t('portal.member.invite')}
          </Button>
        }
        testId="members"
      >
        {(d) => (
          <Table data-testid="members-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('portal.member.name')}</TableHead>
                <TableHead>{t('portal.status')}</TableHead>
                <TableHead>{t('portal.member.invitedOn')}</TableHead>
                <TableHead>{t('portal.member.joined')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('portal.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.members.map((m) => (
                <TableRow key={m.contactId} data-testid="member-row">
                  <TableCell>
                    <Link to="/s/$subAccountId/memberships/members/$contactId" params={{ subAccountId, contactId: m.contactId }} className="text-body-medium text-text hover:underline">
                      {m.name ?? t('shared.record.unnamed')}
                    </Link>
                  </TableCell>
                  <TableCell>
                    <Badge tone={MEMBER_TONE[m.status]}>{t(`portal.member.status.${m.status}` as MessageKey)}</Badge>
                  </TableCell>
                  <TableCell className="text-body text-text-secondary">{m.invitedAt ? format.date(new Date(m.invitedAt)) : '—'}</TableCell>
                  <TableCell className="text-body text-text-secondary">{m.joinedAt ? format.date(new Date(m.joinedAt)) : '—'}</TableCell>
                  <TableCell className="text-end">
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('portal.member.actions', { name: m.name ?? '' })}>
                          <Icon icon={MoreHorizontal} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem onSelect={() => open(m.contactId)}>{t('portal.member.open')}</MenuItem>
                        {m.status === 'removed' ? (
                          <MenuItem onSelect={() => void act({ tool: 'memberships.members.invite', input: { contactIds: [m.contactId] }, done: () => t('portal.member.invited', { count: 1 }), refresh: MEMBER_READS })}>{t('portal.member.inviteAgain')}</MenuItem>
                        ) : (
                          <>
                            <MenuItem onSelect={() => void act({ tool: 'memberships.links.resend', input: { contactId: m.contactId }, done: () => t('portal.member.linkSent'), refresh: [], undoable: false })}>
                              {t('portal.member.resend')}
                            </MenuItem>
                            <MenuItem onSelect={() => setRemoving(m)}>{t('portal.member.remove')}</MenuItem>
                          </>
                        )}
                      </MenuContent>
                    </Menu>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
      <InviteDialog open={inviting} offers={(offers.data?.offers ?? []).filter((o) => o.status === 'published')} onClose={() => setInviting(false)} />
      <RemoveDialog member={removing} onClose={() => setRemoving(null)} />
    </div>
  );
}

function InviteDialog({ open, offers, onClose }: { open: boolean; offers: readonly Offer[]; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [contactIds, setContactIds] = useState<string[]>([]);
  const [offerIds, setOfferIds] = useState<string[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [seen, setSeen] = useState(false);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setContactIds([]);
      setOfferIds([]);
      setError(null);
      setMessage(null);
    }
  }
  const save = async () => {
    const done = await act({
      tool: 'memberships.members.invite',
      input: { contactIds, ...(offerIds.length ? { offerIds } : {}) },
      done: (r) => t('portal.member.invited', { count: r.members.length }),
      refresh: MEMBER_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done?.message) setMessage(done.message);
    else if (done) onClose();
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.member.invite')} closeLabel={t('shell.close')} data-testid="invite-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        {message ? <Notice title={message} /> : null}
        <FieldRow label={t('portal.member.contacts')}>
          <ContactsPicker value={contactIds} onChange={setContactIds} label={t('portal.contacts.add')} id="invite-contacts" />
        </FieldRow>
        <FieldRow label={t('portal.member.withOffers')}>
          <div className="flex flex-col gap-1" data-testid="invite-offers">
            {offers.length === 0 ? <p className="text-small text-text-muted">{t('portal.member.noOffers')}</p> : null}
            {offers.map((o) => (
              <div key={o.id} className="flex items-center gap-2">
                <Checkbox id={`invite-offer-${o.id}`} checked={offerIds.includes(o.id)} onCheckedChange={(on) => setOfferIds(on === true ? [...offerIds, o.id] : offerIds.filter((x) => x !== o.id))} />
                <Label htmlFor={`invite-offer-${o.id}`}>{o.name}</Label>
              </div>
            ))}
          </div>
        </FieldRow>
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {message ? t('shell.close') : t('records.cancel')}
          </Button>
          <Button variant="primary" disabled={contactIds.length === 0} onClick={() => void save()} data-testid="invite-send">
            {t('portal.member.sendInvite')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function RemoveDialog({ member, onClose, onRemoved }: { member: Member | null; onClose: () => void; onRemoved?: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const held = useToolQuery('memberships.entitlements.list', member ? { contactId: member.contactId } : null);
  const paying = (held.data?.entitlements ?? []).filter((e) => e.subscriptionId !== null && (e.status === 'active' || e.status === 'scheduled'));
  const [unticked, setUnticked] = useState<string[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [seen, setSeen] = useState<string | null>(null);
  if ((member?.contactId ?? null) !== seen) {
    setSeen(member?.contactId ?? null);
    setUnticked([]);
    setError(null);
  }
  const save = async () => {
    if (!member) return;
    const cancel = paying.map((e) => e.subscriptionId).filter((id): id is string => id !== null && !unticked.includes(id));
    const done = await act({
      tool: 'memberships.members.remove',
      input: { contactIds: [member.contactId], ...(cancel.length ? { cancelSubscriptionIds: cancel } : {}) },
      done: () => t('portal.member.removed', { name: member.name ?? '' }),
      refresh: MEMBER_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) {
      onClose();
      onRemoved?.();
    }
  };
  return (
    <Dialog open={member !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.member.removeTitle', { name: member?.name ?? '' })} description={t('portal.member.removeHint')} closeLabel={t('shell.close')} data-testid="remove-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        {paying.length ? (
          <fieldset className="flex flex-col gap-1" data-testid="remove-payments">
            <legend className="pb-1 text-small text-text-muted">{t('portal.member.paymentsEnd')}</legend>
            {paying.map((e) => (
              <div key={e.id} className="flex items-center gap-2">
                <Checkbox
                  id={`remove-sub-${e.id}`}
                  checked={!unticked.includes(e.subscriptionId ?? '')}
                  onCheckedChange={(on) => setUnticked(on === true ? unticked.filter((x) => x !== e.subscriptionId) : [...unticked, e.subscriptionId ?? ''])}
                />
                <Label htmlFor={`remove-sub-${e.id}`}>{e.offerName ?? t('portal.item.gone')}</Label>
              </div>
            ))}
          </fieldset>
        ) : null}
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {t('records.cancel')}
          </Button>
          <Button variant="danger" onClick={() => void save()} data-testid="remove-confirm">
            {t('portal.member.remove')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

interface ErasureRequest {
  id: string;
  contactId: string;
  status: string;
  deadline: string;
  reason: string | null;
}

function DeletionRequests() {
  const { t, format } = useApp();
  const act = useAct();
  const list = useToolQuery('memberships.erasure-requests.list', { status: 'open' });
  const [deciding, setDeciding] = useState<{ request: ErasureRequest; action: 'complete' | 'decline' } | null>(null);
  const [reason, setReason] = useState('');
  const open = list.data?.requests ?? [];
  if (open.length === 0) return null;
  const decide = () => {
    if (!deciding) return;
    const { request, action } = deciding;
    void act({
      tool: 'memberships.erasure-requests.decide',
      input: { id: request.id, action, ...(action === 'decline' ? { reason: reason.trim() } : {}) },
      done: () => t(action === 'complete' ? 'portal.erasure.completed' : 'portal.erasure.declined'),
      refresh: ['memberships.erasure-requests.list', 'memberships.members.list'],
      undoable: false,
    }).then(() => setDeciding(null));
  };
  return (
    <Card title={t('portal.erasure.title')} data-testid="erasure-requests">
      <ul className="flex flex-col">
        {open.map((r) => (
          <li key={r.id} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0">
            <span className="min-w-0 flex-1 truncate text-body text-text">
              <ContactName id={r.contactId} />
            </span>
            <span className="text-small text-text-muted">{t('portal.erasure.deadline', { date: format.date(new Date(r.deadline)) })}</span>
            <Button
              size="sm"
              onClick={() => {
                setReason('');
                setDeciding({ request: r, action: 'decline' });
              }}
            >
              {t('portal.erasure.decline')}
            </Button>
            <Button size="sm" variant="primary" onClick={() => setDeciding({ request: r, action: 'complete' })} data-testid="erasure-complete">
              {t('portal.erasure.complete')}
            </Button>
          </li>
        ))}
      </ul>
      <Dialog open={deciding !== null} onOpenChange={(next) => (next ? null : setDeciding(null))}>
        <DialogContent
          title={t(deciding?.action === 'complete' ? 'portal.erasure.completeTitle' : 'portal.erasure.declineTitle')}
          description={t(deciding?.action === 'complete' ? 'portal.erasure.completeHint' : 'portal.erasure.declineHint')}
          closeLabel={t('shell.close')}
          data-testid="erasure-dialog"
        >
          {deciding?.action === 'decline' ? <Textarea aria-label={t('portal.erasure.reason')} value={reason} onChange={(e) => setReason(e.target.value)} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setDeciding(null)}>
              {t('records.cancel')}
            </Button>
            <Button variant={deciding?.action === 'complete' ? 'danger' : 'primary'} disabled={deciding?.action === 'decline' && !reason.trim()} onClick={decide} data-testid="erasure-confirm">
              {t(deciding?.action === 'complete' ? 'portal.erasure.complete' : 'portal.erasure.decline')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </Card>
  );
}

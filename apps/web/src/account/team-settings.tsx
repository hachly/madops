// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Avatar,
  Badge,
  Button,
  Checkbox,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
  MenuTrigger,
  Mono,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@mados/ui';
import { isPrincipalKind, type PrincipalKind } from '@mados/shared';
import { Download, History, KeyRound, MoreHorizontal, Plus, Undo2, UserPlus, Users } from 'lucide-react';
import { useNavigate, useRouterState } from '@tanstack/react-router';
import { useEffect, useState, type ComponentType } from 'react';
import { displayPhone, examplePhone } from '@mados/shared/phone';
import { useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { useBootSession } from '../api/boot.ts';
import { deviceRegion } from '../i18n/format.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { undoEntry } from '../records/undo.ts';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsList, SettingsSearch, SettingsSection } from '../settings/section.tsx';
import { AccountScope } from '../shell/scope.tsx';
import { KeepCardCountry } from './billing-card.tsx';
import { useToast } from '../shell/toasts.tsx';
import { Pager, useCursorPages } from '../money/payments/list-parts.tsx';
import { errorOf, FormDialog, Loaded } from './parts.tsx';
import { useMoney } from '../money/common.tsx';
import { actionWords } from '../shared/actions.ts';
import { IfMay, mayShow, useMay } from '../shared/may.tsx';
import type { ToolName, ToolOutput } from '../api/tools.generated.ts';
import { RoleDialog, type Rights, type Role, type RoleEditing } from './role-editor.tsx';

type RoleRef = { builtIn: 'owner' | 'admin' | 'user' } | { roleId: string };

interface StaffUser {
  id: string;
  name: string;
  firstName: string;
  lastName: string;
  email: string;
  status: 'active' | 'removed';
  role: RoleRef | null;
  phone?: string | null;
  reach?: Reach | null;
}

type Reach = { all: true } | { subAccountIds: string[] } | { none: true };

function ReachPicker({ value, onChange, idPrefix, allowNone = false }: { value: Reach; onChange: (reach: Reach) => void; idPrefix: string; allowNone?: boolean }) {
  const { t } = useApp();
  const kind = 'all' in value ? 'all' : 'none' in value ? 'none' : 'chosen';
  const picked = 'subAccountIds' in value ? value.subAccountIds : [];
  const pages = useCursorPages(kind);
  const list = useToolQuery('clients.list', kind === 'chosen' ? { limit: 50, ...(pages.cursor ? { cursor: pages.cursor } : {}) } : null);
  return (
    <div className="flex flex-col gap-2">
      <Select value={kind} onValueChange={(v) => onChange(v === 'all' ? { all: true } : v === 'none' ? { none: true } : { subAccountIds: picked })}>
        <SelectTrigger id={`${idPrefix}-reach`} data-testid={`${idPrefix}-reach`}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="all">{t('team.reachAll')}</SelectItem>
          <SelectItem value="chosen">{t('team.reachChosen')}</SelectItem>
          {allowNone ? <SelectItem value="none">{t('team.reachNone')}</SelectItem> : null}
        </SelectContent>
      </Select>
      {kind === 'chosen' ? (
        <Loaded query={list} rows={2}>{(data) => (
          <div className="flex flex-col gap-2">
            <div className="flex max-h-56 flex-col gap-1 overflow-y-auto rounded-md border border-border p-2" role="group" aria-label={t('team.reachChosen')} data-testid={`${idPrefix}-reach-list`}>
              {data.clients.length === 0 ? <span className="text-small text-text-muted">{t('team.reachNoClients')}</span> : null}
              {data.clients.map((c) => (
                <label key={c.id} className="flex items-center gap-2 text-body text-text">
                  <Checkbox
                    checked={picked.includes(c.id)}
                    onCheckedChange={(on) => onChange({ subAccountIds: on === true ? [...picked, c.id] : picked.filter((id) => id !== c.id) })}
                    aria-label={c.name}
                  />
                  {c.name}
                </label>
              ))}
            </div>
            <Pager page={pages.page} nextCursor={data.cursor} onNext={pages.next} onPrevious={pages.previous} testId={`${idPrefix}-business-pages`} />
          </div>
        )}</Loaded>
      ) : null}
    </div>
  );
}

function ReachDialog({ user, onClose }: { user: StaffUser | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [reach, setReach] = useState<Reach>(user?.reach ?? { all: true });
  const [seen, setSeen] = useState(user);
  if (user !== seen) {
    setSeen(user);
    setReach(user?.reach ?? { all: true });
  }
  return (
    <FormDialog
      open={user !== null}
      onClose={onClose}
      testId="user-reach"
      title={t('team.reachTitle', { name: user?.name ?? '' })}
      submit={t('wallet.save')}
      disabled={'subAccountIds' in reach && reach.subAccountIds.length === 0}
      fields={['reach']}
      onSubmit={async () => {
        if (!user) return null;
        try {
          await api.change('users.reach.set', { userId: user.id, reach });
          api.cache.invalidate('users.list', 'users.get');
          toast({ message: t('team.reachSaved', { name: user.name }) });
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <FieldRow label={t('team.reach')} htmlFor="user-reach-reach" error={error?.fieldMessage('reach') ?? null}>
          <ReachPicker value={reach} onChange={setReach} idPrefix="user-reach" allowNone />
        </FieldRow>
      )}
    </FormDialog>
  );
}

export function NameDialog({ user, onClose }: { user: { id: string; name: string; firstName: string; lastName: string } | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const { session, setSession } = useSession();
  const { undo } = useSettingsChange();
  const [first, setFirst] = useState(user?.firstName ?? '');
  const [last, setLast] = useState(user?.lastName ?? '');
  const [seen, setSeen] = useState(user);
  if (user !== seen) {
    setSeen(user);
    setFirst(user?.firstName ?? '');
    setLast(user?.lastName ?? '');
  }
  return (
    <FormDialog
      open={user !== null}
      onClose={onClose}
      testId="user-name"
      title={t('team.nameTitle', { name: user?.name ?? '' })}
      submit={t('wallet.save')}
      disabled={!first.trim() && !last.trim()}
      fields={['firstName', 'lastName']}
      onSubmit={async () => {
        if (!user) return null;
        try {
          const { data, entryId } = await api.change('users.update', { userId: user.id, firstName: first.trim(), lastName: last.trim() });
          const refresh = ['users.list', 'users.get', 'session.get'];
          api.cache.invalidate(...refresh);
          if (session !== null && session.userId === user.id && session.userName !== data.name) setSession({ ...session, userName: data.name });
          toast({ message: t('team.nameSaved', { name: data.name }), ...(entryId === null ? {} : { actionLabel: t('records.undo'), onAction: () => void undo([entryId], refresh) }) });
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('team.firstName')} htmlFor="user-name-first" error={error?.fieldMessage('firstName') ?? null}>
            <Input id="user-name-first" autoFocus autoComplete="given-name" maxLength={100} value={first} onChange={(e) => setFirst(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('team.lastName')} htmlFor="user-name-last" error={error?.fieldMessage('lastName') ?? null}>
            <Input id="user-name-last" autoComplete="family-name" maxLength={100} value={last} onChange={(e) => setLast(e.target.value)} />
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}

export function PhoneDialog({ user, onClose }: { user: { id: string; name: string; phone?: string | null } | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [phone, setPhone] = useState(user?.phone ?? '');
  const example = examplePhone(useBootSession().data?.country ?? deviceRegion());
  const [seen, setSeen] = useState(user);
  if (user !== seen) {
    setSeen(user);
    setPhone(user?.phone ?? '');
  }
  return (
    <FormDialog
      open={user !== null}
      onClose={onClose}
      testId="user-phone"
      title={t('team.phoneTitle', { name: user?.name ?? '' })}
      submit={phone.trim() ? t('wallet.save') : t('team.phoneClear')}
      fields={['phone']}
      onSubmit={async () => {
        if (!user) return null;
        try {
          await api.change('users.update', { userId: user.id, phone: phone.trim() || null });
          api.cache.invalidate('users.list', 'users.get');
          toast({ message: t('team.phoneSaved', { name: user.name }) });
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <FieldRow label={t('team.phone')} htmlFor="user-phone-input" error={error?.fieldMessage('phone') ?? null}>
          <Input id="user-phone-input" type="tel" autoFocus autoComplete="tel" placeholder={example} value={phone} onChange={(e) => setPhone(e.target.value)} />
        </FieldRow>
      )}
    </FormDialog>
  );
}

const roleValue = (role: RoleRef | null): string => (role === null ? '' : 'builtIn' in role ? `built:${role.builtIn}` : `role:${role.roleId}`);
const roleRef = (value: string): RoleRef => (value.startsWith('built:') ? { builtIn: value.slice(6) as 'owner' | 'admin' | 'user' } : { roleId: value.slice(5) });

function RoleOptions({ roles }: { roles: Role[] }) {
  const { t } = useApp();
  const builtIns = ['owner', 'admin', 'user'] as const;
  return (
    <>
      {builtIns.map((b) => (
        <SelectItem key={b} value={`built:${b}`}>
          {t(`team.role.${b}`)}
        </SelectItem>
      ))}
      {roles
        .filter((r) => r.builtIn === null)
        .map((r) => (
          <SelectItem key={r.id} value={`role:${r.id}`}>
            {r.name}
          </SelectItem>
        ))}
    </>
  );
}

function InviteDialog({ open, onClose, roles }: { open: boolean; onClose: () => void; roles: Role[] }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [email, setEmail] = useState('');
  const [role, setRole] = useState('built:user');
  const [reach, setReach] = useState<Reach>({ subAccountIds: [] });
  const money = useMoney();
  const [quote, setQuote] = useState<ToolOutput<'client-plans.seats.quote'>>();
  const [quoteError, setQuoteError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!open || api.accountScope) return;
    let here = true;
    void api.call('client-plans.seats.quote', {}).then(
      (result) => { if (here) setQuote(result); },
      (caught: unknown) => { if (here) setQuoteError(errorOf(caught).message); },
    );
    return () => { here = false; };
  }, [api, open, attempt]);
  const waitingForQuote = !api.accountScope && quote === undefined;
  const seatPrice = quote?.seatPrice;
  function close() {
    setEmail('');
    setRole('built:user');
    setReach({ subAccountIds: [] });
    setQuote(undefined);
    setQuoteError(null);
    onClose();
  }
  return (
    <FormDialog
      open={open}
      onClose={close}
      testId="invite"
      title={t('team.invite')}
      submit={t('team.inviteSubmit')}
      disabled={waitingForQuote || !email.trim() || (api.accountScope && 'subAccountIds' in reach && reach.subAccountIds.length === 0)}
      fields={['email', 'role', 'reach']}
      onSubmit={async () => {
        try {
          await api.change('users.invite', { email: email.trim(), role: roleRef(role), ...(api.accountScope ? { reach } : { expectedSeatPrice: quote?.seatPrice ?? null }) });
          api.cache.invalidate('users.list', 'users.invitations.list');
          toast({ message: t('team.invited', { email: email.trim() }) });
          return null;
        } catch (caught) {
          const refused = errorOf(caught);
          if (refused.fieldMessage('expectedSeatPrice')) {
            setQuote(undefined);
            setAttempt((n) => n + 1);
          }
          return refused;
        }
      }}
    >
      {(error) => waitingForQuote ? (
        quoteError === null ? <p role="status">{t('shared.loading')}</p> : (
          <Notice tone="danger" title={t('money.readError')} description={quoteError} action={
            <Button type="button" size="sm" onClick={() => { setQuoteError(null); setAttempt((n) => n + 1); }}>{t('records.retry')}</Button>
          } />
        )
      ) : (
        <>
          <FieldRow label={t('team.email')} htmlFor="invite-email" error={error?.fieldMessage('email') ?? null}>
            <Input id="invite-email" type="email" autoFocus value={email} onChange={(e) => setEmail(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('team.roleLabel')} htmlFor="invite-role" error={error?.fieldMessage('role') ?? null}>
            <Select value={role} onValueChange={setRole}>
              <SelectTrigger id="invite-role">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <RoleOptions roles={roles} />
              </SelectContent>
            </Select>
          </FieldRow>
          {api.accountScope ? (
            <FieldRow label={t('team.reach')} htmlFor="invite-reach" error={error?.fieldMessage('reach') ?? null}>
              <ReachPicker value={reach} onChange={setReach} idPrefix="invite" />
            </FieldRow>
          ) : null}
          {seatPrice ? (
            <p className="text-small text-text-muted" data-testid="invite-seat">
              {t('team.inviteSeat', { price: money(seatPrice.price), interval: t(`agency.plans.per.${seatPrice.interval}`) })}
            </p>
          ) : null}
        </>
      )}
    </FormDialog>
  );
}

const STAFF_CHANGES: readonly ToolName[] = ['users.invite', 'users.invitations.list', 'users.remove', 'users.role.set', 'users.reach.set'];

export function StaffSection() {
  const { t } = useApp();
  const { session } = useSession();
  const { change } = useSettingsChange();
  const [removed, setRemoved] = useState(false);
  const [q, setQ] = useState('');
  const [inviting, setInviting] = useState(false);
  const [phoneOf, setPhoneOf] = useState<StaffUser | null>(null);
  const [nameOf, setNameOf] = useState<StaffUser | null>(null);
  const [reachOf, setReachOf] = useState<StaffUser | null>(null);
  const users = useToolQuery('users.list', { limit: 200, ...(removed ? { removed: true } : {}), ...(q.trim() ? { query: q.trim() } : {}) });
  const roles = useToolQuery('roles.list', {});
  const roleList = roles.data?.roles ?? [];
  const { may, probe } = useMay(STAFF_CHANGES);
  const can = (tool: string) => may !== undefined && mayShow(may, tool);
  const invited = useToolQuery('users.invitations.list', can('users.invitations.list') && !removed && !q.trim() ? {} : null).data?.invitations ?? [];
  const reachShown = (users.data?.users ?? []).some((u) => u.reach != null);
  const roleName = (role: RoleRef): string => ('builtIn' in role ? t(`team.role.${role.builtIn}`) : (roleList.find((r) => r.id === role.roleId)?.name ?? t('team.noRole')));
  return (
    <SettingsSection data-testid="settings-staff">
      <SectionHeader
        title={t('settings.section.staff')}
        actions={
          can('users.invite') ? (
            <Button variant="primary" onClick={() => setInviting(true)} data-testid="invite-open">
              <Icon icon={UserPlus} size="sm" />
              {t('team.invite')}
            </Button>
          ) : null
        }
      />
      {probe}
      <ReadOnlyNotice />
      <SettingsList
        toolbar={
          <>
            <label className="flex items-center gap-2 text-body text-text">
              <Switch checked={removed} onCheckedChange={setRemoved} aria-label={t('team.showRemoved')} />
              {t('team.showRemoved')}
            </label>
            <SettingsSearch label={t('team.search')} value={q} onChange={setQ} />
          </>
        }
      >
        <Loaded query={users}>
          {(data) =>
            data.users.length === 0 && invited.length === 0 ? (
              <EmptyState icon={Users} title={t('team.empty')} />
            ) : (
              <Table data-testid="staff-table">
                <TableHeader>
                  <TableRow>
                    <TableHead>{t('team.name')}</TableHead>
                    <TableHead>{t('team.email')}</TableHead>
                    <TableHead>{t('team.phone')}</TableHead>
                    <TableHead>{t('team.roleLabel')}</TableHead>
                    {reachShown ? <TableHead>{t('team.reach')}</TableHead> : null}
                    <TableHead className="text-end">
                      <span className="sr-only">{t('agency.clients.actions')}</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {data.users.map((u) => (
                    <TableRow key={u.id}>
                      <TableCell className="font-medium">
                        <span className="flex min-w-0 items-center gap-2">
                          <Avatar name={u.name} aria-hidden />
                          {u.status === 'active' && (u.id === session?.userId || can('users.role.set')) ? (
                            <button type="button" className="truncate rounded-sm text-start hover:underline" onClick={() => setNameOf(u)} aria-label={t('team.nameTitle', { name: u.name })} data-testid={`name-${u.email}`}>
                              {u.name}
                            </button>
                          ) : (
                            <span className="truncate">{u.name}</span>
                          )}
                          {u.status === 'removed' ? <Badge>{t('team.removed')}</Badge> : null}
                        </span>
                      </TableCell>
                      <TableCell className="text-text-secondary">{u.email}</TableCell>
                      <TableCell>
                        <button type="button" className="rounded-sm text-start hover:underline" onClick={() => setPhoneOf(u)} aria-label={t('team.phoneTitle', { name: u.name })} data-testid={`phone-${u.name}`}>
                          {u.phone ? <Mono>{displayPhone(u.phone)}</Mono> : <span className="text-text-muted">{t('team.addPhone')}</span>}
                        </button>
                      </TableCell>
                      <TableCell className="w-56">
                        <Select
                          value={roleValue(u.role)}
                          disabled={u.status === 'removed' || u.id === session?.userId || !can('users.role.set')}
                          onValueChange={(v) =>
                            void change({ tool: 'users.role.set', input: { userId: u.id, role: roleRef(v) }, done: () => t('team.roleChanged', { name: u.name }), refresh: ['users.list'] })
                          }
                        >
                          <SelectTrigger aria-label={t('team.roleOf', { name: u.name })}>
                            <SelectValue placeholder={t('team.noRole')} />
                          </SelectTrigger>
                          <SelectContent>
                            <RoleOptions roles={roleList} />
                          </SelectContent>
                        </Select>
                      </TableCell>
                      {reachShown ? (
                        <TableCell>
                          {u.reach ? (
                            <button
                              type="button"
                              className="rounded-sm text-start hover:underline disabled:no-underline"
                              disabled={u.status === 'removed' || u.id === session?.userId || !can('users.reach.set') || (u.role !== null && 'builtIn' in u.role && u.role.builtIn === 'owner')}
                              onClick={() => setReachOf(u)}
                              data-testid={`reach-${u.name}`}
                            >
                              {'all' in u.reach ? t('team.reachAll') : 'none' in u.reach ? t('team.reachNone') : t('team.reachCount', { count: u.reach.subAccountIds.length })}
                            </button>
                          ) : null}
                        </TableCell>
                      ) : null}
                      <TableCell className="w-32 text-end">
                        {u.id === session?.userId || !can('users.remove') ? null : u.status === 'removed' ? (
                          <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'users.restore', input: { userId: u.id }, done: () => t('team.restored', { name: u.name }), refresh: ['users.list'] })}>
                            {t('team.restore')}
                          </Button>
                        ) : (
                          <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'users.remove', input: { userId: u.id }, done: () => t('team.removedDone', { name: u.name }), refresh: ['users.list'] })}>
                            {t('team.remove')}
                          </Button>
                        )}
                      </TableCell>
                    </TableRow>
                  ))}
                  {invited.map((inv) => (
                    <TableRow key={inv.id} data-testid={`invited-${inv.email}`}>
                      <TableCell className="font-medium">
                        <span className="flex min-w-0 items-center gap-2">
                          <Avatar name={inv.email} aria-hidden />
                          <Badge>{t('team.invitedBadge')}</Badge>
                        </span>
                      </TableCell>
                      <TableCell className="text-text-secondary">{inv.email}</TableCell>
                      <TableCell />
                      <TableCell className="w-56 text-text-secondary">{roleName(inv.role)}</TableCell>
                      {reachShown ? <TableCell /> : null}
                      <TableCell className="w-32 text-end">
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => void change({ tool: 'users.invitations.cancel', input: { id: inv.id }, done: () => t('team.invitationCancelled', { email: inv.email }), refresh: ['users.invitations.list'] })}
                        >
                          {t('team.cancelInvitation')}
                        </Button>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )
          }
        </Loaded>
      </SettingsList>
      <InviteDialog open={inviting} onClose={() => setInviting(false)} roles={roleList} />
      <PhoneDialog user={phoneOf} onClose={() => setPhoneOf(null)} />
      <NameDialog user={nameOf} onClose={() => setNameOf(null)} />
      <ReachDialog user={reachOf} onClose={() => setReachOf(null)} />
    </SettingsSection>
  );
}

export function RolesSection() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const roles = useToolQuery('roles.list', {});
  const [editing, setEditing] = useState<RoleEditing | null>(null);
  const [opened, setOpened] = useState(0);
  const open = (next: RoleEditing) => {
    setOpened((n) => n + 1);
    setEditing(next);
  };
  const roleList = roles.data?.roles ?? [];
  const modules = Object.keys(roleList.find((r) => r.builtIn === 'owner')?.rights ?? {});
  return (
    <SettingsSection data-testid="settings-roles">
      <SectionHeader
        title={t('settings.section.roles')}
        actions={
          <Button variant="primary" onClick={() => open({ seed: null })} disabled={!roles.data} data-testid="role-create-open">
            <Icon icon={Plus} size="sm" />
            {t('team.roles.create')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      <SettingsList>
        <Loaded query={roles}>
          {(data) => (
            <Table data-testid="roles-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('team.roles.name')}</TableHead>
                  <TableHead>{t('team.roles.modules')}</TableHead>
                  <TableHead>{t('team.roles.visibility')}</TableHead>
                  <TableHead className="text-end">
                    <span className="sr-only">{t('agency.clients.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {data.roles.map((r) => (
                  <TableRow key={r.id}>
                    <TableCell className="font-medium">
                      {r.builtIn ? t(`team.role.${r.builtIn}`) : r.name}
                      {r.builtIn ? <Badge className="ms-2">{t('team.roles.builtIn')}</Badge> : null}
                    </TableCell>
                    <TableCell className="text-text-muted">{t('team.roles.moduleCount', { count: Object.values(r.rights).filter((a) => a.length > 0).length })}</TableCell>
                    <TableCell className="text-text-muted">{r.onlyAssigned ? t('team.roles.onlyAssignedShort') : t('team.roles.everything')}</TableCell>
                    <TableCell className="text-end">
                      <Menu>
                        <MenuTrigger asChild>
                          <Button size="icon-sm" variant="ghost" aria-label={t('team.roles.more', { name: r.builtIn ? t(`team.role.${r.builtIn}`) : r.name })} data-testid={`role-more-${r.id}`}>
                            <Icon icon={MoreHorizontal} />
                          </Button>
                        </MenuTrigger>
                        <MenuContent>
                          <MenuItem onSelect={() => open({ role: r })}>{r.builtIn ? t('roles.editor.view') : t('wallet.edit')}</MenuItem>
                          <MenuItem onSelect={() => open({ seed: r })}>{t('roles.editor.duplicate')}</MenuItem>
                          {r.builtIn ? null : (
                            <MenuItem className="text-danger" onSelect={() => void change({ tool: 'roles.delete', input: { id: r.id }, done: () => t('team.roles.deleted', { name: r.name }), refresh: ['roles.list'] })}>
                              {t('snapshots.delete')}
                            </MenuItem>
                          )}
                        </MenuContent>
                      </Menu>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </Loaded>
      </SettingsList>
      {editing !== null ? <RoleDialog key={opened} editing={editing} roles={roleList} modules={modules} onClose={() => setEditing(null)} onDuplicate={(r) => open({ seed: r })} /> : null}
    </SettingsSection>
  );
}

interface Key {
  id: string;
  name: string;
  kind: 'master' | 'scoped';
  subAccountIds: string[] | null;
  rights: Record<string, string[]> | null;
  lastFour: string;
  expiresAt: string | null;
  status: string;
}

const KEY_PRESETS: Record<string, Rights> = {
  read: { contacts: ['view'], opportunities: ['view'], conversations: ['view'], calendars: ['view'] },
  crm: { contacts: ['view', 'create', 'edit'], opportunities: ['view', 'create', 'edit'], tasks: ['view', 'create', 'edit'] },
  messaging: { contacts: ['view'], conversations: ['view', 'send'] },
};

export function KeysSection() {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const { change } = useSettingsChange();
  const keys = useToolQuery('keys.list', {});
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState('');
  const [kind, setKind] = useState<'scoped' | 'master'>('scoped');
  const [preset, setPreset] = useState('crm');
  const [secret, setSecret] = useState<string | null>(null);
  const rotate = async (key: Key) => {
    try {
      const { data } = await api.change('keys.rotate', { id: key.id });
      setSecret(data.secret);
      api.cache.invalidate('keys.list');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  return (
    <SettingsSection data-testid="settings-keys">
      <SectionHeader
        title={t('settings.section.api-keys')}
        actions={
          <IfMay tool="keys.create">
            <Button variant="primary" onClick={() => setCreating(true)} data-testid="key-create-open">
              <Icon icon={Plus} size="sm" />
              {t('keys.create')}
            </Button>
          </IfMay>
        }
      />
      <ReadOnlyNotice />
      {secret ? (
        <Notice
          tone="warning"
          title={t('keys.secretTitle')}
          description={
            <span className="flex flex-col gap-2">
              {t('keys.secretOnce')}
              <Mono className="break-all" data-testid="key-secret">
                {secret}
              </Mono>
            </span>
          }
          action={
            <Button size="sm" onClick={() => void navigator.clipboard.writeText(secret)}>
              {t('snapshots.copy')}
            </Button>
          }
        />
      ) : null}
      <SettingsList>
        <Loaded query={keys}>
          {(data) =>
            data.keys.length === 0 ? (
              <EmptyState icon={KeyRound} title={t('keys.empty')} />
            ) : (
              <Table data-testid="keys-table">
                <TableHeader>
                  <TableRow>
                    <TableHead>{t('keys.name')}</TableHead>
                    <TableHead>{t('keys.kind')}</TableHead>
                    <TableHead>{t('keys.secret')}</TableHead>
                    <TableHead>{t('keys.status')}</TableHead>
                    <TableHead className="text-end">
                      <span className="sr-only">{t('agency.clients.actions')}</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {data.keys.map((k) => (
                    <TableRow key={k.id}>
                      <TableCell className="font-medium">{k.name}</TableCell>
                      <TableCell>{k.kind === 'master' ? t('keys.master') : t('keys.scoped')}</TableCell>
                      <TableCell>
                        <Mono>…{k.lastFour}</Mono>
                      </TableCell>
                      <TableCell>
                        <Badge tone={k.status === 'active' ? 'success' : 'neutral'}>{k.status}</Badge>
                        {k.expiresAt ? <span className="ms-2 text-small text-text-muted">{format.date(new Date(k.expiresAt))}</span> : null}
                      </TableCell>
                      <TableCell className="text-end">
                        {k.status === 'active' ? (
                          <>
                            <Button size="sm" variant="ghost" onClick={() => void rotate(k)}>
                              {t('keys.rotate')}
                            </Button>
                            <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'keys.revoke', input: { id: k.id }, done: () => t('keys.revoked', { name: k.name }), refresh: ['keys.list'] })}>
                              {t('keys.revoke')}
                            </Button>
                          </>
                        ) : null}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )
          }
        </Loaded>
      </SettingsList>
      <FormDialog
        open={creating}
        onClose={() => setCreating(false)}
        testId="key-create"
        title={t('keys.create')}
        submit={t('keys.createSubmit')}
        disabled={!name.trim()}
        fields={['name', 'rights', 'expiresAt']}
        onSubmit={async () => {
          try {
            const { data } = await api.change('keys.create', { name: name.trim(), kind, ...(kind === 'scoped' ? { rights: KEY_PRESETS[preset] } : {}) });
            setSecret(data.secret);
            setName('');
            api.cache.invalidate('keys.list');
            return null;
          } catch (caught) {
            return errorOf(caught);
          }
        }}
      >
        {(error) => (
          <>
            <FieldRow label={t('keys.name')} htmlFor="key-name" error={error?.fieldMessage('name') ?? null}>
              <Input id="key-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
            </FieldRow>
            <FieldRow label={t('keys.kind')} htmlFor="key-kind">
              <Select value={kind} onValueChange={(v) => setKind(v as 'scoped' | 'master')}>
                <SelectTrigger id="key-kind">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="scoped">{t('keys.scoped')}</SelectItem>
                  <SelectItem value="master">{t('keys.master')}</SelectItem>
                </SelectContent>
              </Select>
            </FieldRow>
            {kind === 'scoped' ? (
              <FieldRow label={t('keys.rights')} htmlFor="key-rights" error={error?.fieldMessage('rights') ?? null}>
                <Select value={preset} onValueChange={setPreset}>
                  <SelectTrigger id="key-rights">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {Object.keys(KEY_PRESETS).map((p) => (
                      <SelectItem key={p} value={p}>
                        {t(`keys.preset.${p}` as Parameters<typeof t>[0])}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            ) : null}
          </>
        )}
      </FormDialog>
    </SettingsSection>
  );
}

interface LogEntry {
  id: string;
  at: string;
  action: string;
  actionClass: 'reversible' | 'compensatable' | 'irreversible';
  principal: { kind: string; id: string };
  undoOf: string | null;
  lines: { recordKind: string; recordId: string }[];
  module?: string;
}

const LOG_EXPORT_TOOLS = ['activity-log.export'] as const;

function ActivityExport() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const { may, probe } = useMay(LOG_EXPORT_TOOLS);
  const [busy, setBusy] = useState(false);
  const [file, setFile] = useState<string | null>(null);
  const start = async () => {
    setBusy(true);
    try {
      const { data } = await api.change('activity-log.export', api.accountScope ? { wholeAccount: true } : {});
      setFile(data.fileUrl);
      toast({ message: data.fileUrl ? t('activity.exportReady') : t('activity.exportRunning') });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };
  if (may === undefined || !mayShow(may, 'activity-log.export')) return <>{probe}</>;
  return (
    <>
      {probe}
      {file ? (
        <Button asChild variant="secondary">
          <a href={file} target="_blank" rel="noreferrer" data-testid="activity-export-download">
            <Icon icon={Download} size="sm" />
            {t('activity.exportDownload')}
          </a>
        </Button>
      ) : (
        <Button variant="secondary" onClick={() => void start()} disabled={busy} data-testid="activity-export">
          <Icon icon={Download} size="sm" />
          {t('activity.export')}
        </Button>
      )}
    </>
  );
}

const PRINCIPAL_WORDS: Readonly<Record<PrincipalKind, MessageKey>> = {
  user: 'activity.principal.user',
  'connected-assistant': 'activity.principal.connected-assistant',
  'in-app-assistant': 'activity.principal.in-app-assistant',
  'live-ai-agent': 'activity.principal.live-ai-agent',
  routine: 'activity.principal.routine',
  'workflow-ai-step': 'activity.principal.workflow-ai-step',
  workflow: 'activity.principal.workflow',
  app: 'activity.principal.app',
  operator: 'activity.principal.operator',
  import: 'activity.principal.import',
  member: 'activity.principal.member',
  visitor: 'activity.principal.visitor',
  system: 'activity.principal.system',
  provider: 'activity.principal.provider',
};
const principalWords = (kind: string): MessageKey => (isPrincipalKind(kind) ? PRINCIPAL_WORDS[kind] : 'activity.principal.system');

export function ActivitySection() {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [module, setModule] = useState('');
  const record = useRouterState({ select: (s) => new URLSearchParams(s.location.searchStr).get('record') });
  const navigate = useNavigate();
  const moduleFilter = module.trim();
  const pages = useCursorPages(JSON.stringify([api.session.host, api.session.userId, api.subAccountId, record, moduleFilter]));
  const log = useToolQuery('activity-log.list', {
    limit: 50,
    ...(pages.cursor ? { cursor: pages.cursor } : {}),
    ...(record ? { recordId: record } : {}),
    ...(moduleFilter ? { module: moduleFilter } : {}),
    ...(api.accountScope ? { wholeAccount: true } : {}),
  });
  const people = useToolQuery('users.list', { limit: 200 });
  const who = (p: { kind: string; id: string }) => (p.kind === 'user' ? (people.data?.users.find((u) => u.id === p.id)?.name ?? t('activity.someone')) : t(principalWords(p.kind)));
  const undo = async (entry: LogEntry) => {
    try {
      const result = await undoEntry(api, entry.id);
      api.cache.invalidate('activity-log.list');
      toast({ message: result.conflicts.length ? t('records.undoConflict', { reason: result.conflicts.map((c) => c.reason).join(' ') }) : t('records.undone') });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  return (
    <SettingsSection data-testid="settings-activity">
      <SectionHeader title={t('settings.section.activity')} actions={<ActivityExport />} />
      {record ? (
        <p className="flex items-center gap-2 text-body text-text-secondary" data-testid="activity-one-record">
          {t('activity.oneRecord')}
          <Button size="sm" variant="ghost" onClick={() => void navigate({ href: window.location.pathname })}>
            {t('activity.showAll')}
          </Button>
        </p>
      ) : null}
      <SettingsList toolbar={<SettingsSearch label={t('activity.module')} value={module} onChange={setModule} />}>
        <Loaded query={log}>
          {(data) => (
            <>
              {data.entries.length === 0 ? (
                <EmptyState icon={History} title={t('activity.empty')} />
              ) : (
                <Table data-testid="activity-table">
                  <TableHeader>
                    <TableRow>
                      <TableHead>{t('activity.when')}</TableHead>
                      <TableHead>{t('activity.who')}</TableHead>
                      <TableHead>{t('activity.what')}</TableHead>
                      <TableHead>{t('activity.records')}</TableHead>
                      <TableHead className="text-end">
                        <span className="sr-only">{t('records.undo')}</span>
                      </TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {data.entries.map((e) => (
                      <TableRow key={e.id}>
                        <TableCell className="whitespace-nowrap text-text-muted">{format.dateTime(new Date(e.at))}</TableCell>
                        <TableCell>
                          <span className="flex min-w-0 items-center gap-2">
                            {e.principal.kind === 'user' ? <Avatar name={who(e.principal)} size={22} aria-hidden /> : null}
                            <span className="truncate">{who(e.principal)}</span>
                          </span>
                        </TableCell>
                        <TableCell>
                          <span>{actionWords(e.action)}</span>
                          {e.undoOf ? <Badge className="ms-2">{t('activity.undo')}</Badge> : null}
                        </TableCell>
                        <TableCell className="text-text-muted">{format.number(e.lines.length)}</TableCell>
                        <TableCell className="text-end">
                          {e.actionClass === 'reversible' && !e.undoOf ? (
                            <Button size="sm" variant="ghost" onClick={() => void undo(e)} aria-label={t('activity.undoEntry', { action: actionWords(e.action) })}>
                              <Icon icon={Undo2} size="sm" />
                              {t('records.undo')}
                            </Button>
                          ) : null}
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )}
              <Pager page={pages.page} nextCursor={data.cursor} onNext={pages.next} onPrevious={pages.previous} testId="activity-pages" />
            </>
          )}
        </Loaded>
      </SettingsList>
    </SettingsSection>
  );
}

export function accountOnly(Section: ComponentType): ComponentType {
  return function AccountSection() {
    return (
      <KeepCardCountry>
        <AccountScope>
          <Section />
        </AccountScope>
      </KeepCardCountry>
    );
  };
}

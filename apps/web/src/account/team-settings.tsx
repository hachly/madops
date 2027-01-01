// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ZoneNote } from '../shared/date-input.tsx';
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
  ScopeDialog,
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
  cn,
} from '@mados/ui';
import { isPrincipalKind, type PrincipalKind } from '@mados/shared';
import { ChevronRight, Download, History, KeyRound, MoreHorizontal, Plus, Undo2, UserPlus, Users } from 'lucide-react';
import { useNavigate, useRouterState } from '@tanstack/react-router';
import { Fragment, useEffect, useState, type ComponentType } from 'react';
import { displayPhone, examplePhone } from '@mados/shared/phone';
import { ApiProvider, useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { noteDisconnected } from '../api/session.ts';
import { useBoot, useBootSession } from '../api/boot.ts';
import { deviceRegion, dayEnd, dayRange } from '../i18n/format.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { brandMenuKeys } from '../menu.ts';
import { recordRoutes, routeOfKind } from '../records/routes.ts';
import { mayUndo } from '../records/undo.ts';
import { useConfirm } from '../automation/workflows/confirm.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { CopyValue, SettingsField, SettingsList, SettingsSearch, SettingsSection } from '../settings/section.tsx';
import { AccountScope } from '../shell/scope.tsx';
import { KeepCardCountry } from './billing-card.tsx';
import { ChangedValues, changesIn } from './changed-values.tsx';
import { useToast } from '../shell/toasts.tsx';
import { useUndo } from '../shared/act.tsx';
import { DateRange, type DayRange } from '../money/payments/list-parts.tsx';
import { Pager, useCursorPages, usePagedList } from '../shared/pages.tsx';
import { LeavingDialog, signInsOf } from './leaving-dialog.tsx';
import { AppLink, errorOf, FormDialog, Loaded } from './parts.tsx';
import { useDisconnectWords } from './sso-settings.tsx';
import { saveBlob, useMoney } from '../money/common.tsx';
import { actionWords } from '../shared/actions.ts';
import { IfMay, mayShow, useMay } from '../shared/may.tsx';
import { PersonName, PersonPicker, usePeople } from '../shared/people.tsx';
import { featureLabel } from '../shell/features.ts';
import type { ToolName, ToolOutput } from '../api/tools.generated.ts';
import { clientTabHref } from './client-parts.ts';
import { RoleDialog, type Rights, type Role, type RoleEditing } from './role-editor.tsx';
import { ScopePicker, useRightsWords } from './scope-picker.tsx';

type RoleRef = { builtIn: 'owner' | 'admin' | 'user' } | { roleId: string };

interface StaffUser {
  id: string;
  name: string;
  firstName: string;
  lastName: string;
  email: string;
  status: 'active' | 'removed';
  role: RoleRef | null;
  roleName: string | null;
  phone?: string | null;
  reach?: Reach | null;
  beyondReach?: boolean | null;
  companySignIns?: { host: string; emailDomains: string[] }[] | undefined;
  accountStaff?: boolean;
  widerRole?: boolean | null;
  onlyAccountRestores?: boolean | null;
  emailUnconfirmed?: boolean;
}

type Reach = { all: true } | { subAccountIds: string[] } | { none: true };

function ReachPicker({ value, onChange, idPrefix, allowNone = false }: { value: Reach; onChange: (reach: Reach) => void; idPrefix: string; allowNone?: boolean }) {
  const { t } = useApp();
  const kind = 'all' in value ? 'all' : 'none' in value ? 'none' : 'chosen';
  const picked = 'subAccountIds' in value ? value.subAccountIds : [];
  const mine = useToolQuery('users.get', { id: useApi().session.userId }).data?.reach;
  const pages = useCursorPages(kind);
  const list = useToolQuery('clients.list', kind === 'chosen' ? { limit: 50, ...(pages.cursor ? { cursor: pages.cursor } : {}) } : null);
  return (
    <div className="flex flex-col gap-2">
      <Select value={kind} onValueChange={(v) => onChange(v === 'all' ? { all: true } : v === 'none' ? { none: true } : { subAccountIds: picked })}>
        <SelectTrigger id={`${idPrefix}-reach`} data-testid={`${idPrefix}-reach`}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {kind !== 'all' && mine && !('all' in mine) ? null : <SelectItem value="all">{t('team.reachAll')}</SelectItem>}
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

function ReachDialog({ user, roles, onClose }: { user: StaffUser | null; roles: Role[]; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [reach, setReach] = useState<Reach>(user?.reach ?? { all: true });
  const [role, setRole] = useState('');
  const [seen, setSeen] = useState(user);
  if (user !== seen) {
    setSeen(user);
    setReach(user?.reach ?? { all: true });
    setRole('');
  }
  const had = user?.reach && 'subAccountIds' in user.reach ? user.reach.subAccountIds : [];
  const asksRole = user !== null && user.role === null && ('all' in reach ? !(user.reach && 'all' in user.reach) : 'subAccountIds' in reach && reach.subAccountIds.some((id) => !had.includes(id)));
  return (
    <FormDialog
      open={user !== null}
      onClose={onClose}
      testId="user-reach"
      title={t('team.reachTitle', { name: user?.name ?? '' })}
      submit={t('wallet.save')}
      disabled={('subAccountIds' in reach && reach.subAccountIds.length === 0 && !user?.beyondReach) || (asksRole && role === '')}
      fields={['reach', 'role']}
      onSubmit={async () => {
        if (!user) return null;
        try {
          await api.change('users.reach.set', { userId: user.id, reach, ...(asksRole ? { role: roleRef(role) } : {}) });
          api.cache.invalidate('users.list', 'users.get');
          toast({ message: t('team.reachSaved', { name: user.name }) });
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('team.reach')} htmlFor="user-reach-reach" error={error?.fieldMessage('reach') ?? null}>
            <ReachPicker value={reach} onChange={setReach} idPrefix="user-reach" allowNone={!user?.beyondReach} />
            {user?.beyondReach ? <p className="pt-1 text-small text-text-muted">{t('team.reachBeyond')}</p> : null}
          </FieldRow>
          {asksRole ? (
            <FieldRow label={t('team.reachRole')} htmlFor="user-reach-role" error={error?.fieldMessage('role') ?? null}>
              <Select value={role} onValueChange={setRole}>
                <SelectTrigger id="user-reach-role" data-testid="user-reach-role">
                  <SelectValue placeholder={t('team.chooseRole')} />
                </SelectTrigger>
                <SelectContent>
                  <RoleOptions roles={roles} />
                </SelectContent>
              </Select>
            </FieldRow>
          ) : null}
        </>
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

function useRoleOpens(): (role: Pick<Role, 'builtIn' | 'rights'>) => string {
  const { t } = useApp();
  const { accountScope } = useApi();
  const nameOf = useRightsWords().module;
  return ({ builtIn, rights }) => {
    if (builtIn) return t(builtIn === 'user' && accountScope ? 'team.roles.opens.accountUser' : `team.roles.opens.${builtIn}`);
    const on = Object.keys(rights).filter((m) => (rights[m] ?? []).length > 0);
    return on.length === 0 ? t('team.roles.opens.nothing') : [...new Set(on.map(nameOf))].join(', ');
  };
}

function InviteDialog({ open, onClose, roles }: { open: boolean; onClose: () => void; roles: Role[] }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [email, setEmail] = useState('');
  const [role, setRole] = useState('built:user');
  const opens = useRoleOpens();
  const picked = roleRef(role);
  const chosen = 'builtIn' in picked ? { builtIn: picked.builtIn, rights: {} } : roles.find((r) => r.id === picked.roleId);
  const [days, setDays] = useState('7');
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
    setDays('7');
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
      fields={['email', 'role', 'days', 'reach']}
      onSubmit={async () => {
        try {
          await api.change('users.invite', { email: email.trim(), role: roleRef(role), days: Number(days), ...(api.accountScope ? { reach } : { expectedSeatPrice: quote?.seatPrice ?? null }) });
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
            {chosen ? (
              <p className="line-clamp-2 pt-1 text-small text-text-muted" data-testid="invite-role-opens">
                {opens(chosen)}
              </p>
            ) : null}
          </FieldRow>
          <FieldRow label={t('team.inviteDays')} htmlFor="invite-days" error={error?.fieldMessage('days') ?? null}>
            <Input id="invite-days" type="number" required min={1} max={365} step={1} value={days} onChange={(e) => setDays(e.target.value)} />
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
  const { t, brand } = useApp();
  const { session } = useSession();
  const api = useApi();
  const { accountScope } = api;
  const toast = useToast();
  const accountName = brand.adopted ? brand.name : (session?.brand?.name ?? session?.account?.name ?? brand.name);
  const { change } = useSettingsChange();
  const [removed, setRemoved] = useState(false);
  const [q, setQ] = useState('');
  const [inviting, setInviting] = useState(false);
  const [phoneOf, setPhoneOf] = useState<StaffUser | null>(null);
  const [nameOf, setNameOf] = useState<StaffUser | null>(null);
  const [reachOf, setReachOf] = useState<StaffUser | null>(null);
  const [leaving, setLeaving] = useState<StaffUser | null>(null);
  const [demoting, setDemoting] = useState<{ user: StaffUser; role: RoleRef } | null>(null);
  const holding = useToolQuery('users.list', removed ? { limit: 200, holding: true } : null);
  const left = new Set((holding.data?.users ?? []).filter((u) => u.status === 'removed').map((u) => u.id));
  const users = usePagedList('users.list', { limit: 200, ...(removed ? { removed: true } : {}), ...(q.trim() ? { query: q.trim() } : {}) });
  const roles = useToolQuery('roles.list', {});
  const roleList = roles.data?.roles ?? [];
  const { may, probe } = useMay(STAFF_CHANGES);
  const can = (tool: string) => may !== undefined && mayShow(may, tool);
  const invited = useToolQuery('users.invitations.list', can('users.invitations.list') && !removed && !q.trim() ? {} : null).data?.invitations ?? [];
  const reachShown = (users.data?.users ?? []).some((u) => u.reach != null);
  const reachWords = (reach: Reach) => ('all' in reach ? t('team.reachAll') : 'none' in reach ? t('team.reachNone') : t('team.reachCount', { count: reach.subAccountIds.length }));
  const reachNames = (reach: Reach) => {
    const names = 'subAccountIds' in reach ? reach.subAccountIds.flatMap((id) => session?.subAccounts.find((sub) => sub.id === id)?.name ?? []) : [];
    return names.length > 0 && names.length <= 2 && 'subAccountIds' in reach && names.length === reach.subAccountIds.length ? names.join(', ') : reachWords(reach);
  };
  const fixed = (u: StaffUser) => u.beyondReach === true || (!accountScope && u.accountStaff === true);
  const roleName = (role: RoleRef): string => ('builtIn' in role ? t(`team.role.${role.builtIn}`) : (roleList.find((r) => r.id === role.roleId)?.name ?? t('team.noRole')));
  const resend = (inv: ToolOutput<'users.invitations.list'>['invitations'][number]) =>
    change({
      tool: 'users.invite',
      input: { email: inv.email, role: inv.role, days: inv.days, ...(inv.subAccountId === null ? (inv.reach ? { reach: inv.reach } : {}) : { expectedSeatPrice: null }) },
      done: () => t('team.invited', { email: inv.email }),
      refresh: ['users.invitations.list'],
    });
  const copyLink = (id: string) => {
    const link = api.change('users.invitations.link', { id }).then(({ data }) => data.link);
    void Promise.all([link, navigator.clipboard.write([new ClipboardItem({ 'text/plain': link })])]).then(
      () => toast({ message: t('team.linkCopied') }),
      (error: unknown) => toast({ message: errorOf(error).message, tone: 'danger' }),
    );
  };
  const refresh = ['users.list', 'auth.sso.list', 'needs-attention.list'];
  const disconnectWords = useDisconnectWords();
  const noteOf = (u: StaffUser, companySignIn: 'disconnect' | 'keep' | undefined) => (companySignIn === 'disconnect' ? { apply: () => noteDisconnected(signInsOf(u)) } : {});
  const setRole = (u: StaffUser, role: RoleRef, companySignIn?: 'disconnect' | 'keep') =>
    void change({ tool: 'users.role.set', input: { userId: u.id, role, ...(companySignIn ? { companySignIn } : {}) }, ...noteOf(u, companySignIn), done: () => t('team.roleChanged', { name: u.name }), refresh });
  const isOwner = (u: StaffUser) => u.role !== null && 'builtIn' in u.role && u.role.builtIn === 'owner';
  const ofClient = (u: StaffUser | undefined) => accountScope && u?.role === null;
  const groupRow = (title: string) => (
    <TableRow key={title}>
      <TableCell colSpan={6} className="pt-5 text-body-medium text-text-secondary">
        {title}
      </TableCell>
    </TableRow>
  );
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
                  {data.users.flatMap((u, at) => [
                    ofClient(u) && !ofClient(data.users[at - 1]) ? groupRow(t('team.ofClients')) : null,
                    <TableRow key={u.id}>
                      <TableCell className="font-medium">
                        <span className="flex min-w-0 items-center gap-2">
                          <Avatar name={u.name} aria-hidden />
                          {u.status === 'active' && (u.id === session?.userId || (!fixed(u) && can('users.role.set'))) ? (
                            <button type="button" className="truncate rounded-sm text-start hover:underline" onClick={() => setNameOf(u)} aria-label={t('team.nameTitle', { name: u.name })} data-testid={`name-${u.email}`}>
                              {u.name}
                            </button>
                          ) : (
                            <span className="truncate">{u.name}</span>
                          )}
                          {u.status === 'removed' ? <Badge>{t('team.removed')}</Badge> : u.emailUnconfirmed ? <Badge>{t('team.emailUnconfirmed')}</Badge> : null}
                        </span>
                      </TableCell>
                      <TableCell className="text-text-secondary">{u.email}</TableCell>
                      <TableCell>
                        {u.id !== session?.userId && (fixed(u) || !can('users.role.set')) ? (
                          u.phone ? <Mono>{displayPhone(u.phone)}</Mono> : null
                        ) : (
                          <button type="button" className="rounded-sm text-start hover:underline" onClick={() => setPhoneOf(u)} aria-label={t('team.phoneTitle', { name: u.name })} data-testid={`phone-${u.name}`}>
                            {u.phone ? <Mono>{displayPhone(u.phone)}</Mono> : <span className="text-text-muted">{t('team.addPhone')}</span>}
                          </button>
                        )}
                      </TableCell>
                      <TableCell className="w-56">
                        {ofClient(u) ? null : can('users.role.set') ? (
                          <Select
                            value={roleValue(u.role)}
                            disabled={u.status === 'removed' || u.id === session?.userId || (accountScope ? u.beyondReach === true : u.accountStaff === true)}
                            onValueChange={(v) => (accountScope && u.companySignIns && isOwner(u) ? setDemoting({ user: u, role: roleRef(v) }) : setRole(u, roleRef(v)))}
                          >
                            <SelectTrigger aria-label={t('team.roleOf', { name: u.name })}>
                              <SelectValue placeholder={t('team.noRole')} />
                            </SelectTrigger>
                            <SelectContent>
                              <RoleOptions roles={roleList} />
                            </SelectContent>
                          </Select>
                        ) : (
                          <span className="text-text-secondary">{u.role === null ? t('team.noRole') : 'builtIn' in u.role ? t(`team.role.${u.role.builtIn}`) : u.roleName}</span>
                        )}
                      </TableCell>
                      {reachShown ? (
                        <TableCell>
                          {u.reach ? (
                            <button
                              type="button"
                              className="rounded-sm text-start hover:underline disabled:no-underline"
                              disabled={u.status === 'removed' || u.id === session?.userId || !can('users.reach.set') || (u.beyondReach === true && 'all' in u.reach) || (u.role !== null && 'builtIn' in u.role && u.role.builtIn === 'owner')}
                              onClick={() => setReachOf(u)}
                              data-testid={`reach-${u.name}`}
                            >
                              {reachNames(u.reach)}
                            </button>
                          ) : null}
                          {u.reach && u.beyondReach && !('all' in u.reach) ? <p className="text-small text-text-muted">{t('team.reachBeyond')}</p> : null}
                        </TableCell>
                      ) : null}
                      <TableCell className="w-32 text-end">
                        {u.id === session?.userId || !can('users.remove') ? null : u.status === 'removed' ? (
                          <span className="flex justify-end gap-1">
                            {left.has(u.id) && !u.widerRole && !(accountScope && u.beyondReach) ? (
                              <Button size="sm" variant="ghost" onClick={() => setLeaving(u)} data-testid={`hand-over-${u.name}`}>
                                {t('team.leaves.giveOpen')}
                              </Button>
                            ) : null}
                            {fixed(u) || u.onlyAccountRestores ? null : (
                              <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'users.restore', input: { userId: u.id }, done: () => t('team.restored', { name: u.name }), refresh: ['users.list'] })}>
                                {t('team.restore')}
                              </Button>
                            )}
                          </span>
                        ) : fixed(u) ? (
                          accountScope ? null : <span className="text-small text-text-muted">{t('team.removeByAccount', { account: accountName })}</span>
                        ) : u.widerRole ? null : (
                          <Button size="sm" variant="ghost" onClick={() => setLeaving(u)} data-testid={`remove-${u.name}`}>
                            {t('team.remove')}
                          </Button>
                        )}
                      </TableCell>
                    </TableRow>,
                  ])}
                  {accountScope && invited.length > 0 ? groupRow(t('team.invitedBadge')) : null}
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
                      {reachShown ? (
                        <TableCell>
                          {inv.reach ? reachNames(inv.reach) : null}
                          {inv.reach && inv.beyondReach && !('all' in inv.reach) ? <p className="text-small text-text-muted">{t('team.invitedBeyond')}</p> : null}
                        </TableCell>
                      ) : null}
                      <TableCell className="text-end md:whitespace-normal">
                        {can('users.invite') && !inv.beyondReach ? (
                          <span className="whitespace-nowrap">
                            <Button size="sm" variant="ghost" onClick={() => copyLink(inv.id)} data-testid={`copy-link-${inv.email}`}>
                              {t('team.copyLink')}
                            </Button>
                            <Button size="sm" variant="ghost" onClick={() => void resend(inv)} data-testid={`resend-${inv.email}`}>
                              {t('team.resendInvitation')}
                            </Button>
                          </span>
                        ) : null}
                        {inv.beyondReach ? null : (
                          <Button
                            size="sm"
                            variant="ghost"
                            onClick={() => void change({ tool: 'users.invitations.cancel', input: { id: inv.id }, done: () => t('team.invitationCancelled', { email: inv.email }), refresh: ['users.invitations.list'] })}
                          >
                            {t('team.cancelInvitation')}
                          </Button>
                        )}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )
          }
        </Loaded>
        {users.pager}
      </SettingsList>
      <InviteDialog open={inviting} onClose={() => setInviting(false)} roles={roleList} />
      <PhoneDialog user={phoneOf} onClose={() => setPhoneOf(null)} />
      <NameDialog user={nameOf} onClose={() => setNameOf(null)} />
      <ReachDialog user={reachOf} roles={roleList} onClose={() => setReachOf(null)} />
      <ScopeDialog
        open={demoting !== null}
        title={t('team.leaveOwner', { name: demoting?.user.name ?? '', role: demoting ? roleName(demoting.role) : '' })}
        description={t('team.connectedSignIn', { name: demoting?.user.name ?? '', hosts: signInsOf(demoting?.user).host })}
        label={t('settings.section.sso')}
        options={[
          { value: 'disconnect', label: t('team.disconnectSignIn'), description: disconnectWords(signInsOf(demoting?.user).domains) },
          { value: 'keep', label: t('sso.keep'), description: t('team.keepSignInHint') },
        ]}
        confirmLabel={t('team.changeRole')}
        cancelLabel={t('records.cancel')}
        closeLabel={t('shell.close')}
        onCancel={() => setDemoting(null)}
        onConfirm={(value) => {
          const asked = demoting;
          setDemoting(null);
          if (asked) setRole(asked.user, asked.role, value === 'keep' ? 'keep' : 'disconnect');
        }}
      />
      <LeavingDialog user={leaving} onClose={() => setLeaving(null)} />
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
  const opens = useRoleOpens();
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
                    <TableCell className="text-text-muted">
                      <span className={r.builtIn ? 'whitespace-normal' : 'line-clamp-4 whitespace-normal sm:line-clamp-2'}>{opens(r)}</span>
                    </TableCell>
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

const KEY_PRESETS: Record<string, readonly string[]> = {
  read: ['contacts.view', 'opportunities.view', 'conversations.view', 'calendars.view'],
  crm: ['contacts.view', 'contacts.create', 'contacts.edit', 'opportunities.view', 'opportunities.create', 'opportunities.edit', 'tasks.view', 'tasks.create', 'tasks.edit'],
  messaging: ['contacts.view', 'conversations.view', 'conversations.send'],
};
const KEY_TONE = { active: 'success', expired: 'neutral', revoked: 'neutral', stopped: 'warning' } as const;

type Key = ToolOutput<'keys.list'>['keys'][number];

function rightsOf(scopes: readonly string[]): Rights {
  const rights: Record<string, string[]> = {};
  for (const scope of scopes) {
    const [module = '', action = ''] = scope.split('.');
    (rights[module] ??= []).push(action);
  }
  return rights as Rights;
}

export function KeysSection() {
  const { t, format, prefs } = useApp();
  const api = useApi();
  const toast = useToast();
  const { change } = useSettingsChange();
  const words = useRightsWords();
  const keys = useToolQuery('keys.list', {});
  const places = new Map(api.session.subAccounts.map((s) => [s.id, s.name]));
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState('');
  const [kind, setKind] = useState<'scoped' | 'master'>('scoped');
  const [scopes, setScopes] = useState<readonly string[]>(KEY_PRESETS['crm'] ?? []);
  const [endsOn, setEndsOn] = useState('');
  const [secret, setSecret] = useState<{ value: string; oldUntil?: string } | null>(null);
  const preset = Object.entries(KEY_PRESETS).find(([, own]) => own.length === scopes.length && own.every((s) => scopes.includes(s)))?.[0] ?? '';
  const rotate = async (key: Key) => {
    try {
      const { data } = await api.change('keys.rotate', { id: key.id });
      setSecret({ value: data.secret, oldUntil: data.oldSecretValidUntil });
      api.cache.invalidate('keys.list');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  const docs = async () => {
    try {
      const { openapi } = await api.call('api.docs.get', {});
      saveBlob(new Blob([JSON.stringify(openapi, null, 2)], { type: 'application/json' }), 'openapi.json');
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
                {secret.value}
              </Mono>
              {secret.oldUntil ? <span data-testid="key-old-secret">{t('keys.oldSecret', { until: format.dateTime(new Date(secret.oldUntil)) })}</span> : null}
            </span>
          }
          action={
            <Button size="sm" onClick={() => void navigator.clipboard.writeText(secret.value)}>
              {t('snapshots.copy')}
            </Button>
          }
        />
      ) : null}
      <SettingsField
        label={t('keys.address')}
        aside={
          <Button size="sm" variant="ghost" onClick={() => void docs()} data-testid="api-docs">
            <Icon icon={Download} size="sm" />
            {t('keys.docs')}
          </Button>
        }
      >
        <CopyValue wrap value={`${window.location.origin}/api`} copyLabel={t('snapshots.copy')} copiedLabel={t('snapshots.sharedLink.copied')} data-testid="api-address" />
      </SettingsField>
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
                    <TableHead>{t('keys.rights')}</TableHead>
                    <TableHead>{t('keys.where')}</TableHead>
                    <TableHead>{t('keys.madeBy')}</TableHead>
                    <TableHead>{t('keys.ends')}</TableHead>
                    <TableHead>{t('keys.status')}</TableHead>
                    <TableHead className="text-end">
                      <span className="sr-only">{t('agency.clients.actions')}</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {data.keys.map((k) => (
                    <TableRow key={k.id} data-key={k.name}>
                      <TableCell className="font-medium">
                        {k.name} <Mono className="text-text-muted">…{k.lastFour}</Mono>
                      </TableCell>
                      <TableCell className="min-w-56 py-2 whitespace-normal">
                        {k.kind === 'master' || k.rights === null ? (
                          t('keys.master')
                        ) : (
                          <ul>
                            {Object.entries(k.rights).map(([module, actions]) => (
                              <li key={module}>{`${words.module(module)}: ${actions.map(words.action).join(', ')}`}</li>
                            ))}
                          </ul>
                        )}
                      </TableCell>
                      <TableCell>{k.subAccountIds === null ? t('assistants.wholeAccount') : k.subAccountIds.map((id) => places.get(id) ?? t('assistants.otherSubAccount')).join(', ')}</TableCell>
                      <TableCell>
                        <PersonName userId={k.createdBy} />
                      </TableCell>
                      <TableCell>{k.expiresAt ? format.date(new Date(k.expiresAt)) : t('assistants.never')}</TableCell>
                      <TableCell>
                        <Badge tone={KEY_TONE[k.status]}>{t(`keys.status.${k.status}`)}</Badge>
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
        disabled={!name.trim() || (kind === 'scoped' && scopes.length === 0)}
        fields={['name', 'rights', 'expiresAt']}
        onSubmit={async () => {
          try {
            const expiresAt = dayEnd(endsOn, prefs.timeZone);
            const { data } = await api.change('keys.create', { name: name.trim(), kind, ...(kind === 'scoped' ? { rights: rightsOf(scopes) } : {}), ...(expiresAt ? { expiresAt } : {}) });
            setSecret({ value: data.secret });
            setName('');
            setEndsOn('');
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
              <>
                <FieldRow label={t('keys.preset')} htmlFor="key-rights">
                  <Select value={preset} onValueChange={(p) => setScopes(KEY_PRESETS[p] ?? [])}>
                    <SelectTrigger id="key-rights">
                      <SelectValue placeholder={t('keys.preset.own')} />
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
                <ScopePicker label={t('keys.rights')} value={scopes} onChange={setScopes} error={error?.fieldMessage('rights') ?? null} testId="key-scopes" />
              </>
            ) : null}
            <FieldRow label={t('keys.endsOn')} htmlFor="key-ends" error={error?.fieldMessage('expiresAt') ?? null}>
              <Input id="key-ends" type="date" className="w-44" value={endsOn} onChange={(e) => setEndsOn(e.target.value)} />
              <ZoneNote zone={prefs.timeZone} at={dayEnd(endsOn, prefs.timeZone)} className="block pt-1" />
            </FieldRow>
          </>
        )}
      </FormDialog>
    </SettingsSection>
  );
}

type LogEntry = ToolOutput<'activity-log.list'>['entries'][number];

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

const OTHER_MODULES: readonly (readonly [module: string, label: MessageKey, accountOnly?: true])[] = [
  ['clients', 'agency.nav.clients', true],
  ['client-plans', 'agency.nav.plans', true],
  ['brands', 'settings.section.brands', true],
  ['users', 'settings.section.staff'],
  ['settings', 'module.settings'],
];

const PAGES: Readonly<Record<string, string>> = {
  'object-record': 'objects',
  conversation: 'conversations',
  booking: 'calendars/appointments',
  calendar: 'calendars/settings',
  workflow: 'automation/workflows',
};

type LogLine = LogEntry['lines'][number];

function pageOfLine(line: LogLine, subAccountId: string | null, accountScope: boolean): string | null {
  if (line.recordKind === 'client') return accountScope ? clientTabHref(line.recordId, 'details') : null;
  if (subAccountId === null) return null;
  const route = routeOfKind(line.recordKind);
  if (route) return route.replace('$subAccountId', subAccountId).replace('$recordId', line.recordId);
  const page = PAGES[line.recordKind];
  return page ? `/s/${subAccountId}/${page}/${line.recordId}` : null;
}

function nameOfLine(line: LogLine, userName: (id: string) => string | undefined): string | undefined {
  if (line.recordName) return line.recordName;
  for (const side of [line.after, line.before]) {
    const held: Record<string, unknown> = typeof side === 'object' && side !== null ? { ...side } : {};
    const name = [...['name', 'title', 'subject', 'fileName', 'number', 'email'].map((key) => held[key]), typeof held['userId'] === 'string' ? userName(held['userId']) : undefined].find((value) => typeof value === 'string' && value !== '');
    if (typeof name === 'string') return name;
  }
  return undefined;
}

function ChangedRecords({ entry, subAccountId, userName }: { entry: LogEntry; subAccountId: string | null; userName: (id: string) => string | undefined }) {
  const { t } = useApp();
  const { accountScope } = useApi();
  const lines = [...new Map(entry.lines.map((line) => [line.recordId, line])).values()];
  const kindWords = (kind: string) => {
    if (Object.hasOwn(recordRoutes, kind)) return t(`shell.kind.${kind}` as MessageKey);
    if (kind === 'object-record' || kind.startsWith('custom:')) return t('shell.kind.record');
    if (kind === 'booking') return t('calendars.booking.details');
    if (kind === 'client') return t('activity.subAccount');
    if (kind.startsWith('platform.user-')) return t('shell.kind.user');
    const words = kind.replace(/^platform\./, '').replace(/[-.:]/g, ' ').replace(/^ai\b/, 'AI');
    return words.charAt(0).toUpperCase() + words.slice(1);
  };
  return (
    <span className="flex min-w-0 flex-wrap gap-x-3">
      {lines.slice(0, 2).map((line) => {
        const href = pageOfLine(line, subAccountId, accountScope);
        const name = nameOfLine(line, userName);
        const shown = name ?? kindWords(line.recordKind);
        return (
          <span key={line.recordId} className="flex min-w-0 max-w-full gap-1.5">
            {name === undefined ? null : <span className="shrink-0 text-text-muted">{kindWords(line.recordKind)}</span>}
            {href === null ? (
              <span className="truncate">{shown}</span>
            ) : (
              <AppLink href={href} className="truncate rounded-sm text-text-accent hover:underline">
                {shown}
              </AppLink>
            )}
          </span>
        );
      })}
      {lines.length > 2 ? <span className="text-text-muted">{t('activity.more', { count: lines.length - 2 })}</span> : null}
    </span>
  );
}

function Opened({ entry, userName }: { entry: LogEntry; userName: (id: string) => string | undefined }) {
  const { t } = useApp();
  const records = [...new Set(entry.lines.map((line) => line.recordId))].flatMap((id) => {
    const changed = entry.lines.flatMap((line) => (line.recordId === id ? [{ line, changes: changesIn(line) }] : [])).filter((c) => c.changes.length > 0);
    return changed.length > 0 ? [changed] : [];
  });
  return (
    <div className="flex flex-col gap-3 py-2" data-testid="activity-opened">
      {records.slice(0, 20).map((changed) => (
        <div key={changed[0]?.line.recordId} className="flex flex-col gap-1.5">
          {records.length > 1 && changed[0] ? <span className="text-body-medium">{nameOfLine(changed[0].line, userName)}</span> : null}
          {changed.map(({ line, changes }, i) => (
            <ChangedValues key={i} line={line} changes={changes} />
          ))}
        </div>
      ))}
      {records.length > 20 ? <span className="text-text-muted">{t('activity.more', { count: records.length - 20 })}</span> : null}
    </div>
  );
}

export function ActivitySection() {
  const { t, format, prefs } = useApp();
  const api = useApi();
  const [module, setModule] = useState('');
  const [person, setPerson] = useState<string | null>(null);
  const [days, setDays] = useState<DayRange>({ from: '', to: '' });
  const [opened, setOpened] = useState<string | null>(null);
  const { session } = useSession();
  const record = useRouterState({ select: (s) => new URLSearchParams(s.location.searchStr).get('record') });
  const navigate = useNavigate();
  const filters = {
    ...(module ? { module } : {}),
    ...(person ? { principal: { kind: 'user' as const, id: person } } : {}),
    ...dayRange(days, prefs.timeZone),
  };
  const modules = [
    ...brandMenuKeys.map(({ key }) => ({ value: key, label: t(featureLabel(key)) })),
    ...OTHER_MODULES.flatMap(([value, label, accountOnly]) => (accountOnly && !api.accountScope ? [] : [{ value, label: t(label) }])),
  ].sort((a, b) => a.label.localeCompare(b.label));
  const pages = useCursorPages(JSON.stringify([api.session.host, api.session.userId, api.subAccountId, record, filters]));
  const log = useToolQuery('activity-log.list', {
    limit: 50,
    ...(pages.cursor ? { cursor: pages.cursor } : {}),
    ...(record ? { recordId: record } : {}),
    ...filters,
    ...(api.accountScope ? { wholeAccount: true } : {}),
  });
  const { byId } = usePeople();
  const who = (p: { kind: string; id: string }) => (p.kind === 'user' ? (byId(p.id)?.name ?? t('activity.someone')) : t(principalWords(p.kind)));
  const placeOf = (entry: LogEntry) => api.session.subAccounts.find((sub) => sub.id === entry.subAccountId);
  const boot = useBoot();
  const undo = useUndo();
  const { ask, dialog } = useConfirm();
  const undoOf = async (entry: LogEntry) => {
    const optOuts = entry.action === 'contacts.import.start' ? entry.lines.filter((line) => line.recordKind === 'consent-entry').length : 0;
    const question = { title: t('activity.undoImport'), description: t('activity.undoImport.optOuts', { count: optOuts }), confirm: t('records.undo'), cancel: t('activity.undoImport.keep') };
    if (optOuts === 0 || (await ask(question))) await undo([entry.id], ['activity-log.list'], entry.action);
  };
  return (
    <SettingsSection data-testid="settings-activity">
      {dialog}
      <SectionHeader title={t('settings.section.activity')} actions={<ActivityExport />} />
      {record ? (
        <p className="flex items-center gap-2 text-body text-text-secondary" data-testid="activity-one-record">
          {t('activity.oneRecord')}
          <Button size="sm" variant="ghost" onClick={() => void navigate({ href: window.location.pathname })}>
            {t('activity.showAll')}
          </Button>
        </p>
      ) : null}
      <SettingsList
        toolbar={
          <>
            <DateRange value={days} onChange={setDays} testId="activity-dates" />
            <PersonPicker value={person} onChange={setPerson} label={t('activity.person')} placeholder={t('activity.anyone')} clearable className="w-full sm:w-52" />
            <Select value={module || 'all'} onValueChange={(value) => setModule(value === 'all' ? '' : value)}>
              <SelectTrigger aria-label={t('activity.module')} className="w-full sm:w-44">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">{t('activity.allModules')}</SelectItem>
                {modules.map((m) => (
                  <SelectItem key={m.value} value={m.value}>
                    {m.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </>
        }
      >
        <Loaded query={log}>
          {(data) => (
            <>
              {data.entries.length === 0 ? (
                <EmptyState icon={History} title={t(Object.keys(filters).length > 0 ? 'activity.noMatch' : 'activity.empty')} />
              ) : (
                <Table data-testid="activity-table" className="max-md:block max-md:[&_tbody]:block">
                  <TableHeader className="max-md:sr-only">
                    <TableRow>
                      <TableHead>{t('activity.when')}</TableHead>
                      <TableHead>{t('activity.who')}</TableHead>
                      <TableHead>{t('activity.what')}</TableHead>
                      {api.accountScope ? <TableHead>{t('activity.subAccount')}</TableHead> : null}
                      <TableHead>{t('activity.records')}</TableHead>
                      <TableHead className="text-end">
                        <span className="sr-only">{t('records.undo')}</span>
                      </TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {data.entries.map((e) => (
                      <Fragment key={e.id}>
                      <TableRow className="max-md:flex max-md:h-auto max-md:flex-wrap max-md:items-center max-md:gap-x-3 max-md:gap-y-1 max-md:border-b max-md:border-border max-md:py-3 max-md:[&>td]:h-auto max-md:[&>td]:border-0 max-md:[&>td]:p-0">
                        <TableCell className="whitespace-nowrap text-text-muted max-md:order-5">{format.dateTime(new Date(e.at))}</TableCell>
                        <TableCell className="max-md:order-4">
                          <span className="flex min-w-0 items-center gap-2">
                            {e.principal.kind === 'user' ? <Avatar name={who(e.principal)} size={22} aria-hidden /> : null}
                            <span className="truncate">
                              {e.onBehalfOf && e.principal.kind !== 'user' ? t('activity.for', { who: who(e.principal), person: who({ kind: 'user', id: e.onBehalfOf }) }) : who(e.principal)}
                            </span>
                          </span>
                        </TableCell>
                        <TableCell className="max-md:order-1 max-md:min-w-0 max-md:flex-1">
                          {e.lines.some((line) => changesIn(line).length > 0) ? (
                            <button
                              type="button"
                              aria-expanded={opened === e.id}
                              onClick={() => setOpened(opened === e.id ? null : e.id)}
                              className="inline-flex md:-ms-1.5 min-h-control-sm max-w-full items-center gap-1 rounded-sm pe-1 text-start hover:underline"
                              data-testid="activity-open"
                            >
                              <Icon icon={ChevronRight} size="sm" className={cn('shrink-0 text-text-muted transition-transform rtl:-scale-x-100', opened === e.id && 'rotate-90 rtl:rotate-90')} />
                              <span className="truncate">{actionWords(e.action, t)}</span>
                            </button>
                          ) : (
                            <span>{actionWords(e.action, t)}</span>
                          )}
                          {e.undoOf ? <Badge className="ms-2">{t('activity.undo')}</Badge> : null}
                        </TableCell>
                        {api.accountScope ? <TableCell className="max-md:order-6">{placeOf(e)?.name}</TableCell> : null}
                        <TableCell className="max-md:order-3 max-md:w-full max-md:max-w-none">
                          <ChangedRecords entry={e} subAccountId={api.accountScope ? (placeOf(e)?.id ?? null) : api.subAccountId} userName={(id) => byId(id)?.name} />
                        </TableCell>
                        <TableCell className="text-end max-md:order-2">
                          {e.actionClass === 'reversible' && !e.undoOf && boot.data && mayUndo(api.cache, api.accountScope ? undefined : e.action) ? (
                            <Button size="sm" variant="ghost" onClick={() => void undoOf(e)} aria-label={t('activity.undoEntry', { action: actionWords(e.action, t) })}>
                              <Icon icon={Undo2} size="sm" />
                              {t('records.undo')}
                            </Button>
                          ) : null}
                        </TableCell>
                      </TableRow>
                      {opened === e.id && session ? (
                        <TableRow className="hover:bg-surface max-md:block max-md:h-auto">
                          <TableCell colSpan={api.accountScope ? 6 : 5} className="h-auto max-w-none whitespace-normal max-md:block">
                            <ApiProvider session={session} subAccountId={e.subAccountId ?? (api.accountScope ? null : api.subAccountId)}>
                              <Opened entry={e} userName={(id) => byId(id)?.name} />
                            </ApiProvider>
                          </TableCell>
                        </TableRow>
                      ) : null}
                      </Fragment>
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

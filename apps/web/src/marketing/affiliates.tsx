// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Dialog, DialogContent, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Banknote, HandCoins, Plus, Receipt, UserPlus, Users } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useOwnCurrency } from '../api/boot.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { useContactPage } from '../shared/contact-page.ts';
import { addMicros } from '../i18n/format.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { ContactPicker } from '../crm/contact-picker.tsx';
import { ContactLabel, ContactName, ReadState, useAct, useMoney, type Money } from '../money/common.tsx';
import { contactKind } from '../records/kinds.ts';
import { MoneyInput } from '../shared/money-input.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';
import { CopyLine } from './common.tsx';
import { AFFILIATE_LISTS, type AffiliateList } from './search.ts';

const AFFILIATE_STATUSES = ['active', 'paused', 'removed'] as const;
const COMMISSION_STATUSES = ['pending', 'payable', 'paid', 'reversed', 'void'] as const;

export interface Program {
  id: string;
  name: string;
  productIds: string[];
  offerIds: string[];
  commission: { type: 'percent' | 'fixed'; percent: number | null; amount: Money | null; per: 'sale' | 'contact' };
  duration: { kind: 'first' | 'months' | 'lifetime'; months: number | null };
  referralWindowDays: number;
  landingUrl: string | null;
  waitingDays: number;
  levels: { percent: number }[];
  rateSteps: { afterSales: number; percent: number }[];
  affiliates: number;
  createdAt: string;
}

interface Commission {
  id: string;
  affiliateId: string;
  programId: string;
  level: number;
  customerFirstName: string | null;
  amount: Money;
  commission: Money;
  rate: { percent: number } | { amount: Money };
  status: (typeof COMMISSION_STATUSES)[number];
  earnedAt: string;
  payableAt: string;
  paymentId: string | null;
  payoutId: string | null;
}

interface Payout {
  id: string;
  affiliateId: string;
  amount: Money;
  method: 'provider' | 'outside';
  status: 'pending' | 'paid' | 'failed';
  reason: string | null;
  commissionIds: string[];
  createdAt: string;
}

export const AFFILIATE_READS = ['affiliate-programs.list', 'affiliate-programs.get', 'affiliates.list', 'affiliates.get', 'affiliates.commissions.list', 'affiliate-payouts.list', 'metrics.query'] as const;

const TONE: Record<string, 'neutral' | 'accent' | 'danger' | 'warning' | 'success'> = {
  active: 'success',
  paused: 'neutral',
  removed: 'neutral',
  pending: 'warning',
  payable: 'accent',
  paid: 'success',
  reversed: 'neutral',
  void: 'neutral',
  failed: 'danger',
};

export function AffiliateStatus({ status }: { status: string }) {
  const { t } = useApp();
  return <Badge tone={TONE[status] ?? 'neutral'}>{t(`marketing.aff.status.${status}` as MessageKey)}</Badge>;
}

export function useCommissionWords(): (c: Program['commission']) => string {
  const { t, format } = useApp();
  return (c) =>
    c.type === 'percent'
      ? t('marketing.aff.commission.percent', { percent: format.number(c.percent ?? 0) })
      : t(c.per === 'contact' ? 'marketing.aff.commission.perContact' : 'marketing.aff.commission.perSale', { amount: c.amount ? format.micros(c.amount.amountMicros, c.amount.currency) : '' });
}

export function useDurationWords(): (d: Program['duration']) => string {
  const { t } = useApp();
  return (d) => (d.kind === 'months' ? t('marketing.aff.duration.monthsOf', { months: d.months ?? 0 }) : t(`marketing.aff.duration.${d.kind}` as MessageKey));
}

export function usePrograms() {
  return useToolQuery('affiliate-programs.list', {});
}

export interface AffiliateManagerProps {
  list: AffiliateList;
  programId: string | undefined;
  state: string | undefined;
  affiliateId: string | undefined;
  set: (change: { list?: AffiliateList | undefined; program?: string | undefined; state?: string | undefined; affiliate?: string | undefined }) => void;
}

const ALL = 'all';

export function AffiliateManager({ list, programId, state, affiliateId, set }: AffiliateManagerProps) {
  const { t } = useApp();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const programs = usePrograms();
  const [adding, setAdding] = useState(false);
  const [selling, setSelling] = useState(false);
  const [paying, setPaying] = useState(false);
  const [recording, setRecording] = useState(false);
  const states: readonly string[] = list === 'affiliates' ? AFFILIATE_STATUSES : list === 'commissions' ? COMMISSION_STATUSES : [];
  const openProgram = (id: string) => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/marketing/affiliates/programs/$programId', params: { subAccountId, programId: id } });
  };
  return (
    <div className="flex flex-col gap-3" data-testid="affiliate-manager">
      <div className="flex flex-wrap items-center gap-2">
        <Select value={list} onValueChange={(v) => set({ list: v as AffiliateList, state: undefined })}>
          <SelectTrigger className="w-40" aria-label={t('marketing.aff.show')} data-testid="affiliate-list">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {AFFILIATE_LISTS.map((k) => (
              <SelectItem key={k} value={k} data-testid={`affiliate-list-${k}`}>
                {t(`marketing.aff.list.${k}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {list === 'affiliates' || list === 'commissions' ? (
          <Select value={programId ?? ALL} onValueChange={(v) => set({ program: v === ALL ? undefined : v })}>
            <SelectTrigger className="w-48" aria-label={t('marketing.aff.program')} data-testid="affiliate-program-filter">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>{t('marketing.aff.anyProgram')}</SelectItem>
              {(programs.data?.programs ?? []).map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null}
        {states.length ? (
          <Select value={state && states.includes(state) ? state : ALL} onValueChange={(v) => set({ state: v === ALL ? undefined : v })}>
            <SelectTrigger className="w-36" aria-label={t('marketing.statusFilter')} data-testid="affiliate-state-filter">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>{t('marketing.anyStatus')}</SelectItem>
              {states.map((s) => (
                <SelectItem key={s} value={s}>
                  {t(`marketing.aff.status.${s}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null}
        <div className="flex flex-1 flex-wrap justify-end gap-2">
          {list === 'programs' ? (
            <Button variant="primary" onClick={() => openProgram('new')} data-testid="affiliate-program-new">
              <Icon icon={Plus} size="sm" />
              {t('marketing.aff.newProgram')}
            </Button>
          ) : null}
          {list === 'affiliates' ? (
            <Button variant="primary" onClick={() => setAdding(true)} data-testid="affiliate-add">
              <Icon icon={UserPlus} size="sm" />
              {t('marketing.aff.add')}
            </Button>
          ) : null}
          {list === 'commissions' ? (
            <Button variant="primary" onClick={() => setSelling(true)} data-testid="affiliate-sale-add">
              <Icon icon={Receipt} size="sm" />
              {t('marketing.aff.addSale')}
            </Button>
          ) : null}
          {list === 'payouts' ? (
            <>
              <Button onClick={() => setRecording(true)} data-testid="affiliate-payout-record">
                <Icon icon={HandCoins} size="sm" />
                {t('marketing.aff.recordPayout')}
              </Button>
              <Button variant="primary" onClick={() => setPaying(true)} data-testid="affiliate-pay">
                <Icon icon={Banknote} size="sm" />
                {t('marketing.aff.pay')}
              </Button>
            </>
          ) : null}
        </div>
      </div>
      {list === 'programs' ? <ProgramTable onOpen={openProgram} /> : null}
      {list === 'affiliates' ? <AffiliateTable programId={programId} status={state} onOpen={(id) => set({ affiliate: id })} /> : null}
      {list === 'commissions' ? <CommissionTable programId={programId} status={state} /> : null}
      {list === 'payouts' ? <PayoutTable /> : null}
      <AddAffiliateDialog open={adding} onClose={() => setAdding(false)} programId={programId} />
      <AddSaleDialog open={selling} onClose={() => setSelling(false)} />
      <PayDialog open={paying} onClose={() => setPaying(false)} />
      <RecordPayoutDialog open={recording} onClose={() => setRecording(false)} />
      <AffiliateSheet id={affiliateId ?? null} onClose={() => set({ affiliate: undefined })} />
    </div>
  );
}

function ProgramTable({ onOpen }: { onOpen: (id: string) => void }) {
  const { t, format } = useApp();
  const programs = usePrograms();
  const commission = useCommissionWords();
  const duration = useDurationWords();
  return (
    <ReadState query={programs} empty={(d) => d.programs.length === 0} icon={Users} emptyTitle={t('marketing.aff.noPrograms')} testId="affiliate-programs">
      {(d) => (
        <Table data-testid="affiliate-programs-table">
          <TableHeader>
            <TableRow>
              <TableHead>{t('marketing.aff.col.program')}</TableHead>
              <TableHead>{t('marketing.aff.col.commission')}</TableHead>
              <TableHead>{t('marketing.aff.col.lasts')}</TableHead>
              <TableHead className="text-end">{t('marketing.aff.col.affiliates')}</TableHead>
              <TableHead className="text-end">{t('marketing.aff.col.waiting')}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {d.programs.map((p) => (
              <TableRow
                key={p.id}
                tabIndex={0}
                className="cursor-pointer"
                onClick={() => onOpen(p.id)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') onOpen(p.id);
                }}
                data-testid={`affiliate-program-row-${p.id}`}
              >
                <TableCell className="font-medium">{p.name}</TableCell>
                <TableCell>{commission(p.commission)}</TableCell>
                <TableCell>{duration(p.duration)}</TableCell>
                <TableCell className="text-end">
                  <Mono>{format.number(p.affiliates)}</Mono>
                </TableCell>
                <TableCell className="text-end">
                  <Mono>{t('marketing.aff.days', { days: p.waitingDays })}</Mono>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </ReadState>
  );
}

export function AffiliateTable({ programId, status, onOpen }: { programId: string | undefined; status: string | undefined; onOpen: (id: string) => void }) {
  const { t, format } = useApp();
  const money = useMoney();
  const programs = usePrograms();
  const known = AFFILIATE_STATUSES.find((x) => x === status);
  const input = { ...(programId ? { programId } : {}), ...(known ? { status: known } : {}) };
  const list = useToolQuery('affiliates.list', input);
  const contacts = useContactPage((list.data?.affiliates ?? []).map(a => a.contactId));
  const nameOf = (id: string) => programs.data?.programs.find((p) => p.id === id)?.name ?? '';
  return (
    <ReadState query={list} empty={(d) => d.affiliates.length === 0} icon={Users} emptyTitle={t('marketing.aff.noAffiliates')} testId="affiliates">
      {(d) => (
        <Table data-testid="affiliates-table">
          <TableHeader>
            <TableRow>
              <TableHead>{t('marketing.aff.col.affiliate')}</TableHead>
              {programId ? null : <TableHead>{t('marketing.aff.col.program')}</TableHead>}
              <TableHead>{t('marketing.col.status')}</TableHead>
              <TableHead>{t('marketing.aff.col.coupon')}</TableHead>
              <TableHead className="text-end">{t('marketing.aff.col.sales')}</TableHead>
              <TableHead className="text-end">{t('marketing.aff.col.owed')}</TableHead>
              <TableHead className="text-end">{t('marketing.aff.col.paid')}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {d.affiliates.map((a) => (
              <TableRow
                key={a.id}
                tabIndex={0}
                className="cursor-pointer"
                onClick={() => onOpen(a.id)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') onOpen(a.id);
                }}
                data-testid={`affiliate-row-${a.id}`}
              >
                <TableCell>
                  <ContactLabel id={a.contactId} row={contacts.rows.get(a.contactId)} loading={contacts.loading} />
                </TableCell>
                {programId ? null : <TableCell className="text-text-muted">{nameOf(a.programId)}</TableCell>}
                <TableCell>
                  <AffiliateStatus status={a.status} />
                </TableCell>
                <TableCell>{a.coupon ? <Mono>{a.coupon}</Mono> : <span className="text-text-muted">—</span>}</TableCell>
                <TableCell className="text-end">
                  <Mono>{format.number(a.sales)}</Mono>
                </TableCell>
                <TableCell className="text-end">
                  <Mono>{money(a.owed)}</Mono>
                </TableCell>
                <TableCell className="text-end">
                  <Mono>{money(a.paid)}</Mono>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </ReadState>
  );
}

function useAffiliateNames(read = true): (id: string) => string | null {
  const all = useToolQuery('affiliates.list', read ? {} : null);
  const byId = useMemo(() => new Map((all.data?.affiliates ?? []).map((a) => [a.id, a.contactId])), [all.data]);
  return (id) => byId.get(id) ?? null;
}

type Affiliate = ToolOutput<'affiliates.list'>['affiliates'][number];

function AffiliateOptions({ affiliates, owed }: { affiliates: readonly Affiliate[]; owed?: (amount: Money) => string }) {
  const contacts = useContactPage(affiliates.map((a) => a.contactId));
  return affiliates.map((a) => (
    <SelectItem key={a.id} value={a.id}>
      <ContactLabel id={a.contactId} row={contacts.rows.get(a.contactId)} loading={contacts.loading} />
      {owed ? ` · ${owed(a.owed)}` : null}
    </SelectItem>
  ));
}

function useAffiliateContactLabels(rows: readonly { affiliateId: string }[]) {
  const contactOf = useAffiliateNames(rows.length > 0);
  const ids = rows.map(row => contactOf(row.affiliateId)).filter((id): id is string => id !== null);
  const contacts = useContactPage(ids);
  return (affiliateId: string) => {
    const id = contactOf(affiliateId);
    return <ContactLabel id={id} row={id ? contacts.rows.get(id) : undefined} loading={contacts.loading} />;
  };
}

function rateWords(rate: Commission['rate'], format: ReturnType<typeof useApp>['format']): string {
  return 'percent' in rate ? `${format.number(rate.percent)}%` : format.micros(rate.amount.amountMicros, rate.amount.currency);
}

function CommissionTable({ programId, status, affiliateId, compact = false }: { programId?: string | undefined; status?: string | undefined; affiliateId?: string; compact?: boolean }) {
  const { t, format } = useApp();
  const money = useMoney();
  const known = COMMISSION_STATUSES.find((x) => x === status);
  const input = {
    ...(programId ? { programId } : {}),
    ...(affiliateId ? { affiliateId } : {}),
    ...(known ? { status: known } : {}),
  };
  const list = useToolQuery('affiliates.commissions.list', input);
  const contactLabel = useAffiliateContactLabels(affiliateId ? [] : (list.data?.commissions ?? []));
  return (
    <ReadState query={list} empty={(d) => d.commissions.length === 0} icon={Receipt} emptyTitle={t('marketing.aff.noCommissions')} testId="commissions">
      {(d) => (
        <Table data-testid="commissions-table">
          <TableHeader>
            <TableRow>
              <TableHead>{t('marketing.aff.col.earned')}</TableHead>
              {affiliateId ? null : <TableHead>{t('marketing.aff.col.affiliate')}</TableHead>}
              <TableHead>{t('marketing.aff.col.customer')}</TableHead>
              {compact ? null : <TableHead className="text-end">{t('marketing.aff.col.sale')}</TableHead>}
              <TableHead className="text-end">{t('marketing.aff.col.commission')}</TableHead>
              {compact ? null : <TableHead>{t('marketing.aff.col.rate')}</TableHead>}
              <TableHead>{t('marketing.col.status')}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {d.commissions.map((c) => (
              <TableRow key={c.id} data-testid={`commission-row-${c.id}`} data-status={c.status}>
                <TableCell>
                  <Mono>{format.date(new Date(c.earnedAt))}</Mono>
                </TableCell>
                {affiliateId ? null : (
                  <TableCell>
                    {contactLabel(c.affiliateId)}
                    {c.level > 1 ? <span className="ms-1 text-small text-text-muted">{t('marketing.aff.level', { level: c.level })}</span> : null}
                  </TableCell>
                )}
                <TableCell className="text-text-muted">{c.customerFirstName ?? '—'}</TableCell>
                {compact ? null : (
                  <TableCell className="text-end">
                    <Mono>{money(c.amount)}</Mono>
                  </TableCell>
                )}
                <TableCell className="text-end">
                  <Mono>{money(c.commission)}</Mono>
                </TableCell>
                {compact ? null : (
                  <TableCell>
                    <Mono>{rateWords(c.rate, format)}</Mono>
                  </TableCell>
                )}
                <TableCell>
                  <span className="flex flex-col items-start gap-0.5">
                    <AffiliateStatus status={c.status} />
                    {c.status === 'pending' ? <span className="text-small text-text-muted">{t('marketing.aff.payableFrom', { when: format.date(new Date(c.payableAt)) })}</span> : null}
                  </span>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </ReadState>
  );
}

function PayoutTable({ affiliateId }: { affiliateId?: string }) {
  const { t, format } = useApp();
  const money = useMoney();
  const list = useToolQuery('affiliate-payouts.list', affiliateId ? { affiliateId } : {});
  const contactLabel = useAffiliateContactLabels(affiliateId ? [] : (list.data?.payouts ?? []));
  const how = (p: Payout) => (p.method === 'outside' ? t('marketing.aff.paidElsewhere') : t('marketing.aff.paidThroughAccount'));
  return (
    <ReadState query={list} empty={(d) => d.payouts.length === 0} icon={Banknote} emptyTitle={t('marketing.aff.noPayouts')} testId="payouts">
      {(d) => (
        <Table data-testid="payouts-table">
          <TableHeader>
            <TableRow>
              <TableHead>{t('marketing.aff.col.date')}</TableHead>
              {affiliateId ? null : <TableHead>{t('marketing.aff.col.affiliate')}</TableHead>}
              <TableHead className="text-end">{t('marketing.aff.col.amount')}</TableHead>
              {affiliateId ? null : <TableHead>{t('marketing.aff.col.how')}</TableHead>}
              <TableHead>{t('marketing.col.status')}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {d.payouts.map((p) => (
              <TableRow key={p.id} data-testid={`payout-row-${p.id}`} data-status={p.status}>
                <TableCell>
                  <Mono>{format.date(new Date(p.createdAt))}</Mono>
                </TableCell>
                {affiliateId ? null : (
                  <TableCell>
                    {contactLabel(p.affiliateId)}
                  </TableCell>
                )}
                <TableCell className="text-end">
                  <Mono>{money(p.amount)}</Mono>
                  <span className="block text-small text-text-muted">{p.commissionIds.length === 1 ? t('marketing.aff.oneCommission') : t('marketing.aff.commissionsCount', { count: p.commissionIds.length })}</span>
                </TableCell>
                {affiliateId ? null : <TableCell>{how(p)}</TableCell>}
                <TableCell>
                  <span className="flex max-w-64 flex-col items-start gap-0.5 whitespace-normal">
                    <AffiliateStatus status={p.status} />
                    {affiliateId ? <span className="text-small text-text-muted">{how(p)}</span> : null}
                    {p.reason ? <span className="text-small text-danger">{p.reason}</span> : null}
                  </span>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </ReadState>
  );
}

export function AffiliateSheet({ id, onClose }: { id: string | null; onClose: () => void }) {
  const { t } = useApp();
  return (
    <Sheet open={id !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <SheetContent title={t('marketing.aff.affiliate')} closeLabel={t('shell.close')} className="max-sm:w-full sm:w-120" data-testid="affiliate-sheet">
        {id ? <AffiliateBody key={id} id={id} onGone={onClose} /> : null}
      </SheetContent>
    </Sheet>
  );
}

function AffiliateBody({ id, onGone }: { id: string; onGone: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const found = useToolQuery('affiliates.get', { id });
  const programs = usePrograms();
  const a = found.data;
  const siblings = useToolQuery('affiliates.list', a ? { programId: a.programId } : null);
  const [coupon, setCoupon] = useState<string | null>(null);
  const [email, setEmail] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [selling, setSelling] = useState(false);
  const [recording, setRecording] = useState(false);
  const fail = (e: ToolCallError) => {
    setError(e);
    return true;
  };
  const update = (input: object, done: string) => {
    setError(null);
    return act({ tool: 'affiliates.update', input: { id, ...input }, done: () => done, refresh: AFFILIATE_READS, onError: fail });
  };
  if (!a) return <ReadState query={found} empty={() => false} icon={Users} emptyTitle="">{() => null}</ReadState>;
  const program = programs.data?.programs.find((p) => p.id === a.programId);
  const others = (siblings.data?.affiliates ?? []).filter((x) => x.id !== a.id && x.status !== 'removed');
  const couponValue = coupon ?? a.coupon ?? '';
  const emailValue = email ?? a.payoutEmail ?? '';
  return (
    <div className="-mx-4 flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-4 pb-4" data-testid="affiliate-body">
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-title-md text-text" data-testid="affiliate-name">
          <ContactName id={a.contactId} />
        </span>
        <AffiliateStatus status={a.status} />
        {program ? <span className="text-small text-text-muted">{program.name}</span> : null}
      </div>
      {error ? <Notice tone="danger" title={error.message} data-testid="affiliate-error" /> : null}
      <div className="grid grid-cols-3 gap-2">
        <Stat label={t('marketing.aff.col.sales')} value={format.number(a.sales)} />
        <Stat label={t('marketing.aff.col.owed')} value={money(a.owed)} />
        <Stat label={t('marketing.aff.col.paid')} value={money(a.paid)} />
      </div>
      <div className="flex flex-col gap-1">
        <span className="text-small-medium text-text-muted">{t('marketing.aff.referralLink')}</span>
        <CopyLine value={a.referralUrl} testId="affiliate-referral-url" />
        <span className="pt-2 text-small-medium text-text-muted">{t('marketing.aff.recruitLink')}</span>
        <CopyLine value={a.recruitUrl} testId="affiliate-recruit-url" />
      </div>
      {a.status !== 'removed' ? (
        <div className="flex flex-col gap-3">
          <form
            className="flex flex-col gap-1"
            onSubmit={(e) => {
              e.preventDefault();
              void update({ coupon: couponValue.trim() ? couponValue.trim() : null }, t('marketing.aff.couponSaved')).then((ok) => ok && setCoupon(null));
            }}
          >
            <Label htmlFor="affiliate-coupon">{t('marketing.aff.coupon')}</Label>
            <div className="flex gap-2">
              <Input id="affiliate-coupon" className="font-mono" value={couponValue} onChange={(e) => setCoupon(e.target.value.toUpperCase())} data-testid="affiliate-coupon" />
              <Button type="submit" disabled={couponValue === (a.coupon ?? '')} data-testid="affiliate-coupon-save">
                {t('marketing.save')}
              </Button>
            </div>
            <span className="text-small text-text-muted">{t('marketing.aff.couponHint')}</span>
          </form>
          <form
            className="flex flex-col gap-1"
            onSubmit={(e) => {
              e.preventDefault();
              void update({ payoutEmail: emailValue.trim() ? emailValue.trim() : null }, t('marketing.aff.emailSaved')).then((ok) => ok && setEmail(null));
            }}
          >
            <Label htmlFor="affiliate-payout-email">{t('marketing.aff.payoutEmail')}</Label>
            <div className="flex gap-2">
              <Input id="affiliate-payout-email" type="email" value={emailValue} onChange={(e) => setEmail(e.target.value)} />
              <Button type="submit" disabled={emailValue === (a.payoutEmail ?? '')}>
                {t('marketing.save')}
              </Button>
            </div>
          </form>
          <div className="flex flex-col gap-1">
            <Label htmlFor="affiliate-recruiter">{t('marketing.aff.recruiter')}</Label>
            <Select value={a.parentAffiliateId ?? ALL} onValueChange={(v) => void update({ parentAffiliateId: v === ALL ? null : v }, t('marketing.aff.recruiterSaved'))}>
              <SelectTrigger id="affiliate-recruiter" data-testid="affiliate-recruiter">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>{t('marketing.aff.noRecruiter')}</SelectItem>
                <AffiliateOptions affiliates={others} />
              </SelectContent>
            </Select>
          </div>
        </div>
      ) : null}
      <div className="flex flex-wrap gap-2">
        {a.status !== 'removed' ? (
          <>
            <Button size="sm" onClick={() => setSelling(true)} data-testid="affiliate-sheet-sale">
              <Icon icon={Receipt} size="sm" />
              {t('marketing.aff.addSale')}
            </Button>
            <Button size="sm" onClick={() => void update({ status: a.status === 'active' ? 'paused' : 'active' }, a.status === 'active' ? t('marketing.aff.paused') : t('marketing.aff.resumed'))} data-testid="affiliate-pause">
              {a.status === 'active' ? t('marketing.ads.pause') : t('marketing.ads.resume')}
            </Button>
          </>
        ) : null}
        <Button size="sm" onClick={() => setRecording(true)} data-testid="affiliate-sheet-record">
          <Icon icon={HandCoins} size="sm" />
          {t('marketing.aff.recordPayout')}
        </Button>
        <Button
          size="sm"
          variant="primary"
          onClick={() =>
            void act({
              tool: 'affiliate-payouts.create',
              input: { affiliateIds: [a.id] },
              done: (r) => payoutWords(t, r.payouts, money),
              refresh: AFFILIATE_READS,
              undoable: false,
              onError: fail,
            })
          }
          data-testid="affiliate-sheet-pay"
        >
          <Icon icon={Banknote} size="sm" />
          {t('marketing.aff.payNow')}
        </Button>
        {a.status !== 'removed' ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() =>
              void act({ tool: 'affiliates.remove', input: { id: a.id }, done: () => t('marketing.aff.removed'), refresh: AFFILIATE_READS, onError: fail }).then((ok) => {
                if (ok) onGone();
              })
            }
            data-testid="affiliate-remove"
          >
            {t('marketing.aff.remove')}
          </Button>
        ) : null}
      </div>
      <section className="flex flex-col gap-2">
        <h3 className="text-heading text-text">{t('marketing.aff.list.commissions')}</h3>
        <CommissionTable affiliateId={a.id} compact />
      </section>
      <section className="flex flex-col gap-2">
        <h3 className="text-heading text-text">{t('marketing.aff.list.payouts')}</h3>
        <PayoutTable affiliateId={a.id} />
      </section>
      <AddSaleDialog open={selling} onClose={() => setSelling(false)} affiliateId={a.id} />
      <RecordPayoutDialog open={recording} onClose={() => setRecording(false)} affiliateId={a.id} />
    </div>
  );
}

function payoutWords(t: ReturnType<typeof useApp>['t'], payouts: Payout[], money: (m: Money) => string): string {
  if (payouts.length === 0) return t('marketing.aff.nothingPayable');
  const refused = payouts.filter((p) => p.status === 'failed');
  const went = payouts.filter((p) => p.status !== 'failed');
  const reason = refused[0]?.reason ?? '';
  if (went.length === 0) return t('marketing.aff.payRefused', { reason });
  const total = went.map((p) => money(p.amount)).join(' + ');
  return refused.length ? t('marketing.aff.paidSome', { count: went.length, total, failed: refused.length, reason }) : t('marketing.aff.paidAll', { count: went.length, total });
}

export function AddAffiliateDialog({ open, onClose, programId }: { open: boolean; onClose: () => void; programId: string | undefined }) {
  const { t } = useApp();
  const act = useAct();
  const programs = usePrograms();
  const [form, setForm] = useState({ programId: programId ?? '', contactId: null as string | null, coupon: '', parentAffiliateId: '', payoutEmail: '' });
  const [error, setError] = useState<string | null>(null);
  const chosen = form.programId || programId || programs.data?.programs[0]?.id || '';
  const siblings = useToolQuery('affiliates.list', open && chosen ? { programId: chosen } : null);
  const save = async () => {
    if (!form.contactId || !chosen) return;
    setError(null);
    const made = await act({
      tool: 'affiliates.create',
      input: {
        programId: chosen,
        contactId: form.contactId,
        ...(form.coupon.trim() ? { coupon: form.coupon.trim() } : {}),
        ...(form.parentAffiliateId ? { parentAffiliateId: form.parentAffiliateId } : {}),
        ...(form.payoutEmail.trim() ? { payoutEmail: form.payoutEmail.trim() } : {}),
      },
      done: (a) => t('marketing.aff.added', { coupon: a.coupon ?? '' }),
      refresh: AFFILIATE_READS,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (made) {
      setForm({ programId: programId ?? '', contactId: null, coupon: '', parentAffiliateId: '', payoutEmail: '' });
      onClose();
    }
  };
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.aff.add')} description={t('marketing.aff.addAbout')} closeLabel={t('shell.close')} data-testid="affiliate-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <Label htmlFor="affiliate-new-program">{t('marketing.aff.program')}</Label>
          <Select value={chosen} onValueChange={(v) => setForm({ ...form, programId: v, parentAffiliateId: '' })}>
            <SelectTrigger id="affiliate-new-program" data-testid="affiliate-new-program">
              <SelectValue placeholder={t('marketing.aff.pickProgram')} />
            </SelectTrigger>
            <SelectContent>
              {(programs.data?.programs ?? []).map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <ContactPicker
            value={form.contactId}
            onChange={(contactId) => setForm((now) => ({ ...now, contactId }))}
            onUndo={(id) => setForm((now) => (now.contactId === id ? { ...now, contactId: null } : now))}
            label={t('reputation.contact')}
          />
          <Label htmlFor="affiliate-new-coupon">{t('marketing.aff.coupon')}</Label>
          <Input id="affiliate-new-coupon" className="font-mono" value={form.coupon} onChange={(e) => setForm({ ...form, coupon: e.target.value.toUpperCase() })} placeholder={t('marketing.aff.couponMade')} data-testid="affiliate-new-coupon" />
          <Label htmlFor="affiliate-new-recruiter">{t('marketing.aff.recruiter')}</Label>
          <Select value={form.parentAffiliateId || ALL} onValueChange={(v) => setForm({ ...form, parentAffiliateId: v === ALL ? '' : v })}>
            <SelectTrigger id="affiliate-new-recruiter">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>{t('marketing.aff.noRecruiter')}</SelectItem>
              <AffiliateOptions affiliates={(siblings.data?.affiliates ?? []).filter((a) => a.status !== 'removed')} />
            </SelectContent>
          </Select>
          <Label htmlFor="affiliate-new-email">{t('marketing.aff.payoutEmail')}</Label>
          <Input id="affiliate-new-email" type="email" value={form.payoutEmail} onChange={(e) => setForm({ ...form, payoutEmail: e.target.value })} />
          {error ? <Notice tone="danger" title={error} data-testid="affiliate-dialog-error" /> : null}
          <div className="flex justify-end">
            <Button variant="primary" type="submit" disabled={!form.contactId || !chosen} data-testid="affiliate-save">
              {t('marketing.aff.addSubmit')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

const CURRENCIES = ['USD', 'EUR', 'GBP', 'CAD', 'AUD'] as const;

function CurrencySelect({ value, onChange, id }: { value: string; onChange: (currency: string) => void; id?: string }) {
  const { t } = useApp();
  const own = useOwnCurrency();
  const options = [...new Set([...(own ? [own] : []), ...(value ? [value] : []), ...CURRENCIES])];
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger className="w-24" aria-label={t('marketing.aff.currency')} {...(id ? { id } : {})}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {options.map((c) => (
          <SelectItem key={c} value={c}>
            {c}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

export { CurrencySelect };

function AddSaleDialog({ open, onClose, affiliateId }: { open: boolean; onClose: () => void; affiliateId?: string }) {
  const { t } = useApp();
  const act = useAct();
  const money = useMoney();
  const all = useToolQuery('affiliates.list', open && !affiliateId ? { status: 'active' } : null);
  const [who, setWho] = useState('');
  const [contactId, setContactId] = useState<string | null>(null);
  const [amount, setAmount] = useState<number | null>(null);
  const own = useOwnCurrency() ?? '';
  const [picked, setCurrency] = useState<string | null>(null);
  const currency = picked ?? own;
  const [description, setDescription] = useState('');
  const [error, setError] = useState<string | null>(null);
  const chosen = affiliateId ?? who;
  const save = async () => {
    if (amount === null || (!chosen && !contactId)) return;
    setError(null);
    const made = await act({
      tool: 'affiliates.sales.add',
      input: { ...(chosen ? { affiliateId: chosen } : {}), ...(contactId ? { contactId } : {}), amount: { amountMicros: amount, currency }, ...(description.trim() ? { description: description.trim() } : {}) },
      done: (c) => t('marketing.aff.saleAdded', { commission: money(c.commission) }),
      refresh: AFFILIATE_READS,
      undoable: false,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (made) {
      setAmount(null);
      setDescription('');
      setContactId(null);
      onClose();
    }
  };
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.aff.addSale')} closeLabel={t('shell.close')} data-testid="sale-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {affiliateId ? null : (
            <>
              <Label htmlFor="sale-affiliate">{t('marketing.aff.col.affiliate')}</Label>
              <Select value={who || ALL} onValueChange={(v) => setWho(v === ALL ? '' : v)}>
                <SelectTrigger id="sale-affiliate" data-testid="sale-affiliate">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={ALL}>{t('marketing.aff.whoReferred')}</SelectItem>
                  <AffiliateOptions affiliates={all.data?.affiliates ?? []} />
                </SelectContent>
              </Select>
            </>
          )}
          <RecordPicker kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('marketing.aff.customer')} clearable />
          <Label htmlFor="sale-amount">{t('marketing.aff.saleAmount')}</Label>
          <div className="flex gap-2">
            <MoneyInput id="sale-amount" className="flex-1" value={amount} onChange={setAmount} currency={currency} />
            <CurrencySelect value={currency} onChange={setCurrency} />
          </div>
          <Label htmlFor="sale-description">{t('marketing.aff.saleNote')}</Label>
          <Input id="sale-description" value={description} onChange={(e) => setDescription(e.target.value)} />
          {error ? <Notice tone="danger" title={error} data-testid="sale-error" /> : null}
          <div className="flex justify-end">
            <Button variant="primary" type="submit" disabled={amount === null || amount <= 0 || (!chosen && !contactId)} data-testid="sale-save">
              {t('marketing.aff.addSale')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function PayDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const payable = useToolQuery('affiliates.commissions.list', open ? { status: 'payable' } : null);
  const accounts = useToolQuery('payments.accounts.list', open ? {} : null);
  const [left, setLeft] = useState<string[]>([]);
  const [account, setAccount] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const contactOf = useAffiliateNames();
  const byAffiliate = useMemo(() => {
    const map = new Map<string, Map<string, number>>();
    for (const c of payable.data?.commissions ?? []) {
      const sums = map.get(c.affiliateId) ?? new Map<string, number>();
      sums.set(c.commission.currency, addMicros(sums.get(c.commission.currency) ?? 0, c.commission.amountMicros));
      map.set(c.affiliateId, sums);
    }
    return [...map.entries()];
  }, [payable.data]);
  const chosen = byAffiliate.filter(([id]) => !left.includes(id)).map(([id]) => id);
  const ready = (accounts.data?.accounts ?? []).filter((a) => a.status === 'ready');
  const pay = async () => {
    setBusy(true);
    setError(null);
    try {
      const done = await act({
        tool: 'affiliate-payouts.create',
        input: { affiliateIds: chosen, ...(account ? { paymentAccountId: account } : {}) },
        done: (r) => payoutWords(t, r.payouts, money),
        refresh: AFFILIATE_READS,
        undoable: false,
        onError: (e) => {
          setError(e.message);
          return true;
        },
      });
      if (done) {
        setLeft([]);
        onClose();
      }
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.aff.pay')} closeLabel={t('shell.close')} data-testid="pay-dialog">
        <div className="flex flex-col gap-3">
          <ReadState query={payable} empty={(d) => d.commissions.length === 0} icon={Banknote} emptyTitle={t('marketing.aff.nothingPayable')} testId="pay">
            {() => (
              <div className="flex max-h-72 flex-col gap-1 overflow-y-auto" data-testid="pay-rows">
                {byAffiliate.map(([id, sums]) => (
                  <label key={id} className="flex min-h-control items-center gap-2 text-body">
                    <Checkbox checked={!left.includes(id)} onCheckedChange={(c) => setLeft(c === true ? left.filter((x) => x !== id) : [...left, id])} />
                    <span className="min-w-0 flex-1 truncate">
                      <ContactName id={contactOf(id)} />
                    </span>
                    <Mono>{[...sums.entries()].map(([currency, micros]) => format.micros(micros, currency)).join(' + ')}</Mono>
                  </label>
                ))}
              </div>
            )}
          </ReadState>
          {ready.length > 1 ? (
            <>
              <Label htmlFor="pay-account">{t('marketing.aff.payFrom')}</Label>
              <Select value={account || ALL} onValueChange={(v) => setAccount(v === ALL ? '' : v)}>
                <SelectTrigger id="pay-account">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={ALL}>{t('marketing.aff.defaultAccount')}</SelectItem>
                  {ready.map((a) => (
                    <SelectItem key={a.id} value={a.id}>
                      {a.provider}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </>
          ) : null}
          <p className="text-small text-text-muted">{t('marketing.aff.payNote')}</p>
          {error ? <Notice tone="danger" title={error} data-testid="pay-error" /> : null}
          <div className="flex justify-end">
            <Button variant="primary" disabled={busy || chosen.length === 0} onClick={() => void pay()} data-testid="pay-run">
              <Icon icon={Banknote} size="sm" />
              {t('marketing.aff.payCount', { count: chosen.length })}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function RecordPayoutDialog({ open, onClose, affiliateId }: { open: boolean; onClose: () => void; affiliateId?: string }) {
  const { t } = useApp();
  const act = useAct();
  const money = useMoney();
  const all = useToolQuery('affiliates.list', open && !affiliateId ? {} : null);
  const [who, setWho] = useState('');
  const [amount, setAmount] = useState<number | null>(null);
  const own = useOwnCurrency() ?? '';
  const [picked, setCurrency] = useState<string | null>(null);
  const currency = picked ?? own;
  const [note, setNote] = useState('');
  const [error, setError] = useState<string | null>(null);
  const chosen = affiliateId ?? who;
  const save = async () => {
    if (!chosen) return;
    setError(null);
    const made = await act({
      tool: 'affiliate-payouts.record',
      input: { affiliateId: chosen, ...(amount !== null && amount > 0 ? { amount: { amountMicros: amount, currency } } : {}), ...(note.trim() ? { note: note.trim() } : {}) },
      done: (p) => t('marketing.aff.recorded', { amount: money(p.amount) }),
      refresh: AFFILIATE_READS,
      undoable: false,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (made) {
      setAmount(null);
      setNote('');
      onClose();
    }
  };
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.aff.recordPayout')} description={t('marketing.aff.recordDescription')} closeLabel={t('shell.close')} data-testid="record-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {affiliateId ? null : (
            <>
              <Label htmlFor="record-affiliate">{t('marketing.aff.col.affiliate')}</Label>
              <Select value={who} onValueChange={setWho}>
                <SelectTrigger id="record-affiliate" data-testid="record-affiliate">
                  <SelectValue placeholder={t('marketing.aff.pickAffiliate')} />
                </SelectTrigger>
                <SelectContent>
                  <AffiliateOptions affiliates={all.data?.affiliates ?? []} owed={money} />
                </SelectContent>
              </Select>
            </>
          )}
          <Label htmlFor="record-amount">{t('marketing.aff.recordAmount')}</Label>
          <div className="flex gap-2">
            <MoneyInput id="record-amount" className="flex-1" value={amount} onChange={setAmount} currency={currency} />
            <CurrencySelect value={currency} onChange={setCurrency} />
          </div>
          <span className="text-small text-text-muted">{t('marketing.aff.recordHint')}</span>
          <Label htmlFor="record-note">{t('marketing.aff.recordNote')}</Label>
          <Textarea id="record-note" rows={2} value={note} onChange={(e) => setNote(e.target.value)} />
          {error ? <Notice tone="danger" title={error} data-testid="record-error" /> : null}
          <div className="flex justify-end">
            <Button variant="primary" type="submit" disabled={!chosen} data-testid="record-save">
              {t('marketing.aff.recordPayout')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

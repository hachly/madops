// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, cn, Dialog, DialogContent, FieldRow, Icon, Input, NavItem, NavItemBody, Notice, Textarea } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ChevronLeft, type LucideIcon } from 'lucide-react';
import { useCallback, useState, type CSSProperties, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import type { OfferItem, Plan } from './types.ts';
import { ContactLabel, useMoney } from '../money/common.tsx';
import { useContactPage } from '../shared/contact-page.ts';
import { CreateFooter } from '../shared/create-dialog.tsx';

export function usePlanPrice(): (plan: Pick<Plan, 'amount' | 'recurring'> & { trialDays?: number }) => string {
  const { t } = useApp();
  const money = useMoney();
  return (plan) => {
    const price = plan.recurring?.payments
      ? t('money.price.payments', { count: plan.recurring.payments, amount: money(plan.amount) })
      : plan.recurring
        ? plan.recurring.every === 1
          ? t(`portal.plan.every.${plan.recurring.interval}` as MessageKey, { price: money(plan.amount) })
          : t(`portal.plan.everyN.${plan.recurring.interval}` as MessageKey, { price: money(plan.amount), count: plan.recurring.every })
        : t('portal.plan.once', { price: money(plan.amount) });
    return plan.trialDays ? t('portal.plan.withTrial', { price, days: plan.trialDays }) : price;
  };
}

type MemberRecord = { id: string; contactId: string };

type MemberRowsProps<T extends MemberRecord> = {
  rows: readonly T[];
  children: (row: T, name: ReactNode) => ReactNode;
};

export function MemberNameRows<T extends MemberRecord>({ rows, children }: MemberRowsProps<T>) {
  const pages: ReactNode[] = [];
  const pageSize = 100;
  for (let offset = 0; offset < rows.length; offset += pageSize) {
    const page = rows.slice(offset, offset + pageSize);
    pages.push(<MemberNamePage key={page[0]!.id} rows={page}>{children}</MemberNamePage>);
  }
  return pages;
}

function MemberNamePage<T extends MemberRecord>({ rows, children }: MemberRowsProps<T>) {
  const contacts = useContactPage(rows.map(row => row.contactId));
  return rows.map(row => children(row, <ContactLabel id={row.contactId} row={contacts.rows.get(row.contactId)} loading={contacts.loading} />));
}

export const PARTS = ['courses', 'offers', 'members', 'communities', 'events', 'certificates', 'pages', 'videos', 'reviews', 'reports', 'points'] as const;
export type Part = (typeof PARTS)[number];

export function isPart(value: string): value is Part {
  return (PARTS as readonly string[]).includes(value);
}

export function BackToPart({ subAccountId, part }: { subAccountId: string; part: Part }) {
  const { t } = useApp();
  return (
    <Link
      to="/s/$subAccountId/memberships/$part"
      params={{ subAccountId, part }}
      className="-ms-1 inline-flex items-center gap-1 rounded-sm px-1 text-body text-text-muted hover:text-text"
      data-testid="portal-back"
    >
      <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
      {t(`portal.part.${part}` as MessageKey)}
    </Link>
  );
}

export function StatusBadge({ status }: { status: string }) {
  const { t } = useApp();
  return <Badge tone={status === 'published' ? 'success' : 'neutral'}>{t(status === 'published' ? 'portal.status.published' : 'portal.status.draft')}</Badge>;
}

export function NameDialog({
  open,
  title,
  nameLabel,
  description,
  submitLabel,
  initial,
  onClose,
  onSubmit,
  children,
  testId,
}: {
  open: boolean;
  title: string;
  nameLabel: string;
  description?: string;
  submitLabel: string;
  initial?: { name: string; description?: string };
  onClose: () => void;
  onSubmit: (value: { name: string; description: string }) => Promise<ToolCallError | null>;
  children?: ReactNode;
  testId?: string;
}) {
  const { t } = useApp();
  const [seen, setSeen] = useState(false);
  const [name, setName] = useState('');
  const [text, setText] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setName(initial?.name ?? '');
      setText(initial?.description ?? '');
      setError(null);
    }
  }
  const submit = async () => {
    setBusy(true);
    const refused = await onSubmit({ name: name.trim(), description: text.trim() });
    setBusy(false);
    setError(refused);
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={title} closeLabel={t('shell.close')} data-testid={testId}>
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
        >
          {error && !error.fieldMessage('name') ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
          <FieldRow label={nameLabel} htmlFor="portal-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="portal-name" autoFocus readOnly={busy} value={name} onChange={(e) => setName(e.target.value)} data-testid="portal-name" />
          </FieldRow>
          {description !== undefined ? (
            <FieldRow label={description} htmlFor="portal-description">
              <Textarea id="portal-description" readOnly={busy} value={text} onChange={(e) => setText(e.target.value)} />
            </FieldRow>
          ) : null}
          {children}
          <CreateFooter onCancel={onClose} action={submitLabel} disabled={busy || !name.trim()} testId="portal-name-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function useHeldBy(offerId: string | null) {
  const held = useToolQuery('memberships.entitlements.list', offerId ? { offerId } : null);
  const active = (held.data?.entitlements ?? []).filter((e) => e.status === 'active' || e.status === 'paused');
  return { holders: new Set(active.map((e) => e.contactId)).size, paying: new Set(active.filter((e) => e.subscriptionId !== null).map((e) => e.subscriptionId)).size };
}

export function useItemNames(): { name: (item: OfferItem) => string; loading: boolean } {
  const { t } = useApp();
  const courses = useToolQuery('memberships.courses.list', {});
  const communities = useToolQuery('memberships.communities.list', {});
  const pages = useToolQuery('memberships.pages.list', {});
  const events = useToolQuery('memberships.events.list', {});
  const name = useCallback(
    (item: OfferItem): string => {
      const list = { course: courses.data, community: communities.data, channel: communities.data, page: pages.data, event: events.data, file: null }[item.kind];
      if (list === undefined) return '…';
      const found =
        item.kind === 'course'
          ? courses.data?.courses.find((c) => c.id === item.id)?.name
          : item.kind === 'community'
            ? communities.data?.communities.find((c) => c.id === item.id)?.name
            : item.kind === 'channel'
              ? communities.data?.communities.flatMap((c) => c.channels.map((ch) => ({ ...ch, group: c.name }))).find((ch) => ch.id === item.id)?.name
              : item.kind === 'page'
                ? pages.data?.pages.find((p) => p.id === item.id)?.name
                : item.kind === 'event'
                  ? events.data?.events.find((e) => e.id === item.id)?.name
                  : undefined;
      return found ?? t('portal.item.gone');
    },
    [communities.data, courses.data, events.data, pages.data, t],
  );
  return { name, loading: courses.data === undefined || communities.data === undefined };
}

export function Cover({ url, icon, className }: { url: string | null; icon: LucideIcon; className?: string }) {
  return (
    <span className={cn('flex aspect-video shrink-0 items-center justify-center overflow-hidden rounded-md bg-accent-soft text-text-accent', className)}>
      {url ? <img src={url} alt="" className="size-full object-cover" data-testid="cover" /> : <Icon icon={icon} />}
    </span>
  );
}

export function ProgressBar({ done, of, label }: { done: number; of: number; label: string }) {
  const percent = of > 0 ? Math.min(100, Math.round((done / of) * 100)) : 0;
  return (
    <div className="h-1.5 w-full overflow-hidden rounded-full bg-chip" role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={of} aria-valuenow={done}>
      <div className="h-full w-(--done) rounded-full bg-accent" style={{ '--done': `${percent}%` } as CSSProperties} />
    </div>
  );
}

export interface Section {
  id: string;
  label: string;
  icon: LucideIcon;
  count?: number;
}

export function SectionList({ sections, open, picked, onOpen, label, children }: { sections: readonly Section[]; open: string; picked: boolean; onOpen: (id: string | undefined) => void; label: string; children: ReactNode }) {
  const { t } = useApp();
  return (
    <div className="flex min-h-0 flex-1">
      <nav className={cn('w-full shrink-0 flex-col gap-px p-3 md:flex md:w-52 md:border-e md:border-border', picked ? 'hidden' : 'flex')} aria-label={label}>
        {sections.map((s) => (
          <NavItem key={s.id} asChild icon={s.icon} label={s.label} current={s.id === open} {...(s.count ? { count: s.count } : {})}>
            <button type="button" className="w-full text-start" onClick={() => onOpen(s.id)} data-testid={`section-${s.id}`}>
              <NavItemBody icon={s.icon} label={s.label} {...(s.count ? { count: s.count } : {})} />
            </button>
          </NavItem>
        ))}
      </nav>
      <div className={cn('min-w-0 flex-1 px-4 py-4 md:block md:px-6 md:py-5', picked ? 'block' : 'hidden')} data-testid={`section-body-${open}`}>
        <button type="button" onClick={() => onOpen(undefined)} className="-ms-1 mb-3 inline-flex items-center gap-1 rounded-sm px-1 text-body text-text-muted hover:text-text md:hidden" data-testid="section-back">
          <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
          {t('portal.sections.all')}
        </button>
        {children}
      </div>
    </div>
  );
}

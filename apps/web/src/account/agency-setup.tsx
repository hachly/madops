// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon } from '@mados/ui';
import { Circle, CircleCheck, ListChecks } from 'lucide-react';
import { useLocation } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import { useAllowed } from '../api/boot.ts';
import type { ToolName } from '../api/tools.generated.ts';
import { useScopedApi, useSession, useToolQuery } from '../api/api-context.tsx';
import type { Session } from '../api/session.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useOpenSetupStep, useSetupReturn, type SetupStep } from './setup-steps.tsx';
import { AppLink } from './parts.tsx';
import { CHOOSE_PLAN_HREF } from './billing-settings.tsx';
import { ownBusinessOnly } from './billing-types.ts';

const hiddenKey = (userId: string) => `madops.agency-setup-hidden.${userId}`;

function wasHidden(key: string): boolean {
  try {
    return localStorage.getItem(key) === '1';
  } catch {
    return false;
  }
}

const ACTIONS = {
  logo: ['brands.update'],
  domain: ['brands.domains.add', 'brands.domains.verify'],
  email: ['brands.domains.add', 'brands.email-domain.set'],
  card: ['billing.payment-methods.set'],
  phone: [],
  team: ['users.invite'],
  payments: ['payments.accounts.connect', 'brands.payment-account.set'],
  snapshot: ['snapshots.create'],
  client: ['clients.create'],
} as const satisfies Record<string, readonly ToolName[]>;
const COMPLETION_READ = {
  logo: 'brands.list',
  domain: 'brands.list',
  email: 'brands.list',
  payments: 'brands.list',
  card: 'billing.get',
  phone: 'phone-numbers.list',
  team: 'users.list',
  snapshot: 'snapshots.list',
  client: 'account.home.get',
} as const satisfies Record<keyof typeof ACTIONS, ToolName>;
const GUIDE_TOOLS: ToolName[] = Object.values(ACTIONS).flat();

const setupStep = (id: keyof typeof ACTIONS): SetupStep => ({
  id: `setup-step-${id}`,
  completionRead: COMPLETION_READ[id],
  ...(id === 'payments' ? { followupPath: '/agency/settings/brands' } : {}),
});
const SETUP_STEPS = (Object.keys(ACTIONS) as (keyof typeof ACTIONS)[]).map(setupStep);

interface Step {
  id: keyof typeof ACTIONS;
  done: boolean | null;
  href: string;
}

function OwnNumber({ session, subAccountId, onRead }: { session: Session; subAccountId: string; onRead: (has: boolean) => void }) {
  const api = useScopedApi(session, subAccountId);
  useEffect(() => {
    let live = true;
    api.call('phone-numbers.list', {}).then(
      (found) => live && onRead(found.numbers.length > 0),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [api, onRead]);
  return null;
}

export function AgencySetupGuide({ clients, ownBusiness = null }: { clients: number | null; ownBusiness?: string | null }) {
  const { t, format } = useApp();
  const { session } = useSession();
  const returningTo = useLocation({ select: (location) => location.state.onboardingStep });
  const key = hiddenKey(session?.userId ?? '');
  const [hidden, setHidden] = useState(() => wasHidden(key));
  const { allowed } = useAllowed(hidden ? null : GUIDE_TOOLS);
  const brands = useToolQuery('brands.list', hidden ? null : {});
  const billing = useToolQuery('billing.get', hidden ? null : {});
  const snapshots = useToolQuery('snapshots.list', hidden ? null : {});
  const users = useToolQuery('users.list', hidden ? null : {});
  const invitations = useToolQuery('users.invitations.list', hidden ? null : {});
  const [hasNumber, setHasNumber] = useState<boolean | null>(null);
  useSetupReturn(hidden ? [] : SETUP_STEPS);
  const openStep = useOpenSetupStep();
  if (hidden) return null;
  const brand = brands.data?.brands.find((b) => b.isDefault) ?? null;
  const planFirst = ownBusinessOnly(billing.data);
  const steps: Step[] = [
    { id: 'logo', done: brand ? brand.logoUrl !== null : null, href: '/agency/settings/brands' },
    { id: 'domain', done: brands.data ? brands.data.brands.some((b) => b.domains.some((d) => d.purpose === 'app' && d.status === 'verified')) : null, href: '/agency/settings/brands' },
    { id: 'email', done: brand ? !brand.email.neutral : null, href: '/agency/settings/brands' },
    { id: 'card', done: billing.data ? billing.data.card !== null : null, href: '/agency/settings/billing' },
    { id: 'phone', done: ownBusiness === null ? null : hasNumber, href: `/s/${ownBusiness ?? ''}/settings/phone-numbers` },
    { id: 'team', done: users.data && invitations.data ? users.data.users.length > 1 || invitations.data.invitations.length > 0 : null, href: '/agency/settings/staff' },
    { id: 'payments', done: brands.data ? brands.data.brands.some((b) => b.paymentAccountId !== null) : null, href: '/agency/settings/payment-accounts' },
    { id: 'snapshot', done: snapshots.data ? snapshots.data.snapshots.length > 0 : null, href: '/agency/snapshots' },
    { id: 'client', done: clients === null ? null : clients > 0, href: planFirst ? CHOOSE_PLAN_HREF : '/agency/clients?create=1' },
  ];
  const known = steps.filter((s) => s.done !== null && ACTIONS[s.id].every((tool) => allowed?.has(tool)));
  const reader = session !== null && ownBusiness !== null && hasNumber === null ? <OwnNumber session={session} subAccountId={ownBusiness} onRead={setHasNumber} /> : null;
  if (known.length === 0 || (known.every((s) => s.done) && !known.some((s) => `setup-step-${s.id}` === returningTo))) return reader;
  const hide = () => {
    try {
      localStorage.setItem(key, '1');
    } catch {
    }
    setHidden(true);
  };
  const guide = (
    <Card
      data-testid="agency-setup"
      title={
        <span className="inline-flex items-center gap-2">
          <Icon icon={ListChecks} size="sm" className="text-text-muted" />
          {t('agency.setup.title')}
          <span className="text-small text-text-muted">{t('onboarding.home.progress', { done: format.number(known.filter((s) => s.done).length), total: format.number(known.length) })}</span>
        </span>
      }
      actions={
        <Button size="sm" variant="ghost" onClick={hide} data-testid="agency-setup-hide">
          {t('onboarding.home.hide')}
        </Button>
      }
    >
      <ul className="flex flex-col px-3 pb-2">
        {known.map((s) => (
          <li key={s.id} id={`setup-step-${s.id}`} tabIndex={-1} className="flex items-center gap-2 border-t border-border py-2 first:border-t-0" data-step={s.id} data-done={s.done}>
            <Icon icon={s.done ? CircleCheck : Circle} size="sm" className={s.done ? 'text-success' : 'text-text-muted'} />
            <span className="flex min-w-0 flex-1 flex-col">
              <span className={s.done ? 'text-body text-text-muted line-through' : 'text-body text-text'}>{t(`agency.setup.${s.id}` as MessageKey)}</span>
              {s.id === 'client' && planFirst && !s.done ? (
                <span className="text-small text-text-muted" data-testid="agency-setup-client-plan">
                  {t('agency.setup.clientPlan')}
                </span>
              ) : null}
            </span>
            {!s.done ? (
              <AppLink href={s.href} onClick={s.id === 'client' && planFirst ? undefined : openStep(setupStep(s.id))} className="shrink-0 text-small text-text-accent hover:underline" data-testid={`agency-setup-go-${s.id}`}>
                {s.id === 'client' && planFirst ? t('agency.setup.choosePlan') : t('onboarding.home.setUp')}
              </AppLink>
            ) : null}
          </li>
        ))}
      </ul>
    </Card>
  );
  return (
    <>
      {reader}
      {guide}
    </>
  );
}

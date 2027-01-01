// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Input, Label, Notice, Skeleton } from '@mados/ui';
import { ExternalLink, Plus, Store, Trash2 } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useBootSession } from '../../api/boot.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { ReadError, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard } from '../../settings/section.tsx';
import { CalendarPicker } from '../../shared/calendar-picker.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { NewCalendarDialog } from './new-calendar.tsx';
import { REFRESH, pageUrl } from './parts.tsx';
import type { CalendarRow, Money } from './types.ts';

type Menu = NonNullable<ToolOutput<'calendars.menus.get'>['menu']>;
type Category = Menu['categories'][number];
type Service = Category['services'][number];
type AddOn = Service['addOns'][number];
type DraftAddOn = Omit<AddOn, 'id'> & { id?: string };
type DraftService = Omit<Service, 'addOns'> & { addOns: DraftAddOn[] };
type DraftCategory = { name: string; services: DraftService[] };

const MENU_READS = [...REFRESH, 'calendars.menus.get'];

export function ServiceMenu({ calendars, header }: { calendars: readonly CalendarRow[]; header: (actions: ReactNode) => ReactNode }) {
  const query = useToolQuery('calendars.menus.get', {});
  const session = useBootSession();
  const business = session.data?.currency ?? null;
  const error = query.error ?? (session.data ? null : session.error);
  if (error)
    return (
      <>
        {header(null)}
        <ReadError
          error={error}
          onRetry={() => {
            void query.refresh();
            void session.refresh();
          }}
        />
      </>
    );
  if (!query.data || business === null)
    return (
      <>
        {header(null)}
        <Skeleton className="h-48 w-full" />
      </>
    );
  return <MenuEditor key={JSON.stringify(query.data.menu)} menu={query.data.menu} business={business} calendars={calendars} header={header} />;
}

function MenuEditor({ menu, business, calendars, header }: { menu: Menu | null; business: string; calendars: readonly CalendarRow[]; header: (actions: ReactNode) => ReactNode }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [categories, setCategories] = useState<DraftCategory[]>(() => menu?.categories ?? []);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [adding, setAdding] = useState<number | null>(null);
  const dirty = JSON.stringify(categories) !== JSON.stringify(menu?.categories ?? []);
  const setCategory = (i: number, next: DraftCategory) => setCategories(categories.map((c, j) => (j === i ? next : c)));
  const onMenu = categories.flatMap((c) => c.services.map((s) => s.calendarId));
  const free = calendars.find((c) => c.active && !onMenu.includes(c.id))?.id;
  const addService = (i: number, calendarId: string) => setCategories((now) => now.map((c, j) => (j === i ? { ...c, services: [...c.services, { calendarId, price: ownPrice(calendarId) ?? price(0), addOns: [] }] } : c)));
  const ownPrice = (calendarId: string) => {
    const own = calendars.find((c) => c.id === calendarId);
    return own?.product?.price ?? own?.payment?.price ?? null;
  };
  const currency = categories.flatMap((c) => c.services)[0]?.price.currency ?? business;
  const price = (amountMicros: number): Money => ({ amountMicros, currency });
  const save = async () => {
    setBusy(true);
    setError(null);
    const result = await change({
      tool: 'calendars.menus.update',
      input: {
        categories: categories.map((c) => ({
          name: c.name.trim(),
          services: c.services.map((s) => ({ calendarId: s.calendarId, price: s.price, addOns: s.addOns.map((a) => ({ ...(a.id ? { id: a.id } : {}), name: a.name.trim(), price: a.price, extraMinutes: a.extraMinutes })) })),
        })),
      },
      manage: true,
      done: () => t('calendars.menu.saved'),
      refresh: MENU_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    setBusy(false);
    return result.ok;
  };
  const guard = useLeaveGuard(() => dirty, { place: (search) => search['show'], save });
  const actions = (
    <>
      {menu ? (
        <Button asChild variant="secondary">
          <a href={pageUrl(menu.link)} target="_blank" rel="noreferrer" data-testid="menu-open-page">
            <Icon icon={ExternalLink} size="sm" />
            {t('calendars.menu.openPage')}
          </a>
        </Button>
      ) : null}
      <Button variant="primary" disabled={!dirty || busy} onClick={() => void save()} data-testid="menu-save">
        {t('calendars.menu.save')}
      </Button>
    </>
  );
  const addCategory = () => setCategories([...categories, { name: t('calendars.menu.newCategoryName'), services: [] }]);
  return (
    <>
      {header(actions)}
      {guard.question}
      <NewCalendarDialog service open={adding !== null} onClose={() => setAdding(null)} onCreated={(id) => (adding === null ? undefined : addService(adding, id))} />
      <div className="flex max-w-200 flex-col gap-8" data-testid="service-menu">
        {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
        {categories.length === 0 ? (
          <EmptyState
            icon={Store}
            title={t('calendars.menu.empty')}
            action={
              <Button onClick={addCategory} data-testid="menu-add-category">
                <Icon icon={Plus} size="sm" />
                {t('calendars.menu.addCategory')}
              </Button>
            }
          />
        ) : null}
        {categories.map((cat, i) => (
          <SettingsCard
            key={i}
            data-testid={`menu-category-${i}`}
            title={<Input aria-label={t('calendars.menu.categoryName', { n: i + 1 })} value={cat.name} onChange={(e) => setCategory(i, { ...cat, name: e.target.value })} data-testid={`menu-category-${i}-name`} />}
            aside={
              <Button size="icon-sm" variant="ghost" aria-label={t('calendars.menu.removeCategory', { name: cat.name })} onClick={() => setCategories(categories.filter((_, j) => j !== i))}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            }
          >
            <div className="flex flex-col divide-y divide-border">
              {cat.services.map((s, k) => (
                <ServiceRow
                  key={k}
                  n={k + 1}
                  service={s}
                  calendars={calendars}
                  onChange={(next) => setCategory(i, { ...cat, services: cat.services.map((x, j) => (j === k ? next : x)) })}
                  onRemove={() => setCategory(i, { ...cat, services: cat.services.filter((_, j) => j !== k) })}
                  newPrice={price}
                  ownPrice={ownPrice}
                  testId={`menu-category-${i}-service-${k}`}
                />
              ))}
            </div>
            <div className="mt-2 flex flex-wrap gap-2">
              <Button size="sm" variant="ghost" onClick={() => setAdding(i)} data-testid={`menu-category-${i}-new-service`}>
                <Icon icon={Plus} size="sm" />
                {t('calendars.menu.newService')}
              </Button>
              {free ? (
                <Button size="sm" variant="ghost" onClick={() => addService(i, free)} data-testid={`menu-category-${i}-add-service`}>
                  <Icon icon={Plus} size="sm" />
                  {t('calendars.menu.addCalendar')}
                </Button>
              ) : null}
            </div>
          </SettingsCard>
        ))}
        {categories.length > 0 ? (
          <Button variant="secondary" className="self-start" onClick={addCategory} data-testid="menu-add-category">
            <Icon icon={Plus} size="sm" />
            {t('calendars.menu.addCategory')}
          </Button>
        ) : null}
      </div>
    </>
  );
}

function ServiceRow({ n, service, calendars, onChange, onRemove, newPrice, ownPrice, testId }: { n: number; service: DraftService; calendars: readonly CalendarRow[]; onChange: (next: DraftService) => void; onRemove: () => void; newPrice: (micros: number) => Money; ownPrice: (calendarId: string) => Money | null; testId: string }) {
  const { t } = useApp();
  const name = calendars.find((c) => c.id === service.calendarId)?.name ?? t('calendars.menu.service', { n });
  const setAddOn = (i: number, next: DraftAddOn) => onChange({ ...service, addOns: service.addOns.map((a, j) => (j === i ? next : a)) });
  return (
    <div className="flex flex-col gap-3 py-4" data-testid={testId}>
      <div className="flex flex-wrap items-end gap-3">
        <div className="flex min-w-56 flex-1 flex-col gap-1.5">
          <Label htmlFor={`${testId}-calendar`}>{t('calendars.menu.calendar')}</Label>
          <CalendarPicker id={`${testId}-calendar`} label={t('calendars.menu.calendar')} value={service.calendarId} onChange={(calendarId) => (calendarId ? onChange({ ...service, calendarId, price: ownPrice(calendarId) ?? service.price }) : undefined)} />

        </div>
        <div className="flex w-40 flex-col gap-1.5">
          <Label htmlFor={`${testId}-price`}>{t('calendars.menu.price')}</Label>
          <MoneyInput id={`${testId}-price`} value={service.price.amountMicros} currency={service.price.currency} onChange={(m) => onChange({ ...service, price: { ...service.price, amountMicros: m ?? 0 } })} />
        </div>
        <Button size="icon-sm" variant="ghost" className="mb-1" aria-label={t('calendars.menu.removeService', { name })} onClick={onRemove}>
          <Icon icon={Trash2} size="sm" />
        </Button>
      </div>
      <div className="flex flex-col gap-2 ps-4">
        {service.addOns.map((a, i) => (
          <div key={a.id ?? `new-${i}`} className="flex flex-wrap items-center gap-2" data-testid={`${testId}-addon-${i}`}>
            <Input className="min-w-40 flex-1" aria-label={t('calendars.menu.addOnName', { n: i + 1 })} value={a.name} onChange={(e) => setAddOn(i, { ...a, name: e.target.value })} />
            <div className="w-36">
              <MoneyInput value={a.price.amountMicros} currency={a.price.currency} label={t('calendars.menu.addOnPrice', { n: i + 1 })} onChange={(m) => setAddOn(i, { ...a, price: { ...a.price, amountMicros: m ?? 0 } })} />
            </div>
            <Input type="number" min={0} step={5} className="w-24" aria-label={t('calendars.menu.addOnMinutes', { n: i + 1 })} value={a.extraMinutes} onChange={(e) => setAddOn(i, { ...a, extraMinutes: Math.max(0, Number(e.target.value) || 0) })} />
            <span className="text-small text-text-muted">{t('calendars.menu.extraMinutes')}</span>
            <Button size="icon-sm" variant="ghost" aria-label={t('calendars.menu.removeAddOn', { name: a.name })} onClick={() => onChange({ ...service, addOns: service.addOns.filter((_, j) => j !== i) })}>
              <Icon icon={Trash2} size="sm" />
            </Button>
          </div>
        ))}
        <Button size="sm" variant="ghost" className="self-start" onClick={() => onChange({ ...service, addOns: [...service.addOns, { name: '', price: newPrice(0), extraMinutes: 0 }] })} data-testid={`${testId}-add-addon`}>
          <Icon icon={Plus} size="sm" />
          {t('calendars.menu.addAddOn')}
        </Button>
      </div>
    </div>
  );
}

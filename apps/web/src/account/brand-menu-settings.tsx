// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, cn, EmptyState, FieldRow, Icon, Input, Mono, NavGroup, NavItem, NavItemBody, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import {
  Boxes,
  ChevronDown,
  ChevronUp,
  ExternalLink,
  FolderKanban,
  GripVertical,
  Images,
  LayoutGrid,
  Link2,
  Mail,
  Palette,
  Pencil,
  Phone,
  Plus,
  Trash2,
  type LucideIcon,
} from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { moduleIcons } from '../menu.ts';
import { menuView, worded } from '../shell/menu-view.ts';
import { useParkedPage } from '../shell/parked.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { FormDialog, Loaded } from './parts.tsx';
import { MenuLayoutsSection } from './menu-layouts-settings.tsx';

type Menu = ToolOutput<'brands.menu.get'>;
type Item = Menu['items'][number];
type OpenIn = NonNullable<Item['link']>['openIn'];

const BRAND_MENU = '';

const ICONS: Record<string, LucideIcon> = {
  dashboard: moduleIcons.home,
  conversations: moduleIcons.conversations,
  calendars: moduleIcons.calendars,
  contacts: moduleIcons.contacts,
  companies: moduleIcons.companies,
  opportunities: moduleIcons.opportunities,
  tasks: moduleIcons.tasks,
  projects: FolderKanban,
  'custom-objects': Boxes,
  payments: moduleIcons.payments,
  phone: Phone,
  email: Mail,
  marketing: moduleIcons.marketing,
  workflows: moduleIcons.automation,
  sites: moduleIcons.sites,
  memberships: moduleIcons.memberships,
  reputation: moduleIcons.reputation,
  reporting: moduleIcons.reporting,
  ai: moduleIcons['ai-agents'],
  media: Images,
};

const iconOf = (item: Item): LucideIcon => (item.link ? (item.link.openIn === 'new-tab' ? ExternalLink : Link2) : (ICONS[item.key] ?? LayoutGrid));

function isHttps(value: string): boolean {
  try {
    return new URL(value.trim()).protocol === 'https:';
  } catch {
    return false;
  }
}

const newLinkKey = () => `link-${crypto.randomUUID().slice(0, 8)}`;

function move<T>(list: readonly T[], from: number, to: number): T[] {
  const next = [...list];
  const [item] = next.splice(from, 1);
  if (item !== undefined) next.splice(to, 0, item);
  return next;
}

function MenuPreview({ items, words }: { items: readonly Item[]; words: Readonly<Record<string, string>> | undefined }) {
  const { t } = useApp();
  const parked = useParkedPage();
  const { rows, links } = menuView({ items: worded(items.filter((i) => !i.hidden), words), layout: null, t, opens: (page) => !parked(page.key) });
  const line = (key: string, icon: LucideIcon, label: string, className?: string) => (
    <NavItem key={key} asChild icon={icon} label={label} className={cn(className)}>
      <span data-testid={`brand-menu-preview-${key}`}>
        <NavItemBody icon={icon} label={label} />
      </span>
    </NavItem>
  );
  const link = (item: Item) => line(item.key, iconOf(item), item.label);
  return (
    <Card title={t('brands.menu.preview')} data-testid="brand-menu-preview">
      <div className="flex flex-col gap-3 p-3">
        <div data-menu className="dark group/menu flex w-full flex-col rounded-md bg-sidebar py-2 text-text">
          <NavGroup>
            {rows.map((row) => {
              if (row.kind === 'link') return link(row.item);
              if (row.kind === 'page') return line(row.entry.page.key, row.entry.page.icon, row.entry.label);
              return [line(row.id, row.icon, row.label), ...(row.home ? [] : row.pages.map((p) => line(p.page.key, p.page.icon, p.label, 'menu:ps-8')))];
            })}
          </NavGroup>
          {links.length ? <NavGroup>{links.map(link)}</NavGroup> : null}
        </div>
      </div>
    </Card>
  );
}

function LinkDialog({ open, item, onClose, onSave, allowIds }: { open: boolean; item: Item | null; onClose: () => void; onSave: (item: Item) => void; allowIds: boolean }) {
  const { t } = useApp();
  const [label, setLabel] = useState(item?.label ?? '');
  const [url, setUrl] = useState(item?.link?.url ?? '');
  const [openIn, setOpenIn] = useState<OpenIn>(item?.link?.openIn ?? 'new-tab');
  const [passIds, setPassIds] = useState(item?.link?.passIds ?? false);
  const urlProblem = url.trim() !== '' && !isHttps(url);
  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="brand-menu-link"
      title={t(item ? 'brands.menu.editLink' : 'brands.menu.addLink')}
      submit={t(item ? 'brands.menu.saveLink' : 'brands.menu.addLink')}
      disabled={!label.trim() || !isHttps(url)}
      onSubmit={() => {
        onSave({ key: item?.key ?? newLinkKey(), label: label.trim(), hidden: item?.hidden ?? false, link: { url: url.trim(), openIn, passIds } });
        return Promise.resolve(null);
      }}
    >
      {() => (
        <>
          <FieldRow label={t('brands.menu.linkLabel')} htmlFor="brand-menu-link-label">
            <Input id="brand-menu-link-label" autoFocus value={label} onChange={(e) => setLabel(e.target.value)} data-testid="brand-menu-link-label" />
          </FieldRow>
          <FieldRow label={t('brands.menu.linkUrl')} htmlFor="brand-menu-link-url" error={urlProblem ? t('brands.menu.urlHint') : null}>
            <Input id="brand-menu-link-url" inputMode="url" placeholder={t('brands.menu.urlPlaceholder')} value={url} onChange={(e) => setUrl(e.target.value)} data-testid="brand-menu-link-url" />
          </FieldRow>
          <FieldRow label={t('brands.menu.openIn')}>
            <Select value={openIn} onValueChange={(value) => setOpenIn(value === 'app' ? 'app' : 'new-tab')}>
              <SelectTrigger aria-label={t('brands.menu.openIn')} data-testid="brand-menu-link-open-in">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="app">{t('brands.menu.openIn.app')}</SelectItem>
                <SelectItem value="new-tab">{t('brands.menu.openIn.new-tab')}</SelectItem>
              </SelectContent>
            </Select>
          </FieldRow>
          <label className="flex items-start gap-2 text-body text-text">
            <Switch checked={passIds} onCheckedChange={setPassIds} aria-label={t('brands.menu.passIds')} data-testid="brand-menu-link-pass-ids" />
            <span className="flex flex-col gap-0.5">
              {t('brands.menu.passIds')}
              {passIds && !allowIds ? <span className="text-small text-text-muted">{t('brands.menu.passIdsOff')}</span> : null}
            </span>
          </label>
        </>
      )}
    </FormDialog>
  );
}

function ItemRow({
  item,
  index,
  count,
  dragging,
  onDrag,
  onChange,
  onMove,
  onEdit,
  onRemove,
}: {
  item: Item;
  index: number;
  count: number;
  dragging: number | null;
  onDrag: (index: number | null) => void;
  onChange: (item: Item) => void;
  onMove: (from: number, to: number) => void;
  onEdit: () => void;
  onRemove: () => void;
}) {
  const { t } = useApp();
  const name = item.label || item.key;
  return (
    <li
      draggable
      onDragStart={() => onDrag(index)}
      onDragEnd={() => onDrag(null)}
      onDragOver={(e) => {
        e.preventDefault();
        if (dragging !== null && dragging !== index) {
          onMove(dragging, index);
          onDrag(index);
        }
      }}
      className={cn('flex flex-wrap items-center gap-2 border-b border-border px-2 py-1.5 last:border-b-0', dragging === index && 'bg-hover')}
      data-testid={`brand-menu-item-${item.key}`}
    >
      <Icon icon={GripVertical} size="sm" className="shrink-0 cursor-grab text-text-muted" />
      <Icon icon={iconOf(item)} size="sm" className={cn('shrink-0', item.hidden ? 'text-text-muted' : 'text-text-secondary')} />
      <Input
        className="w-48 min-w-0 flex-1"
        value={item.label}
        aria-label={t('brands.menu.itemName', { n: index + 1 })}
        onChange={(e) => onChange({ ...item, label: e.target.value })}
        data-testid={`brand-menu-item-${item.key}-label`}
      />
      {item.link ? (
        <span className="flex min-w-0 items-center gap-1">
          <Badge>{t(item.link.openIn === 'app' ? 'brands.menu.openIn.app' : 'brands.menu.openIn.new-tab')}</Badge>
          <Mono className="max-w-48 truncate text-mono-small text-text-muted">{item.link.url}</Mono>
        </span>
      ) : null}
      {item.hidden ? <Badge>{t('brands.menu.hidden')}</Badge> : null}
      <span className="ms-auto flex items-center gap-1">
        <Switch checked={!item.hidden} onCheckedChange={(on) => onChange({ ...item, hidden: !on })} aria-label={t('brands.menu.show', { name })} data-testid={`brand-menu-item-${item.key}-shown`} />
        <Button variant="ghost" size="icon-sm" aria-label={t('brands.menu.moveUp', { name })} disabled={index === 0} onClick={() => onMove(index, index - 1)} data-testid={`brand-menu-item-${item.key}-up`}>
          <Icon icon={ChevronUp} size="sm" />
        </Button>
        <Button variant="ghost" size="icon-sm" aria-label={t('brands.menu.moveDown', { name })} disabled={index === count - 1} onClick={() => onMove(index, index + 1)} data-testid={`brand-menu-item-${item.key}-down`}>
          <Icon icon={ChevronDown} size="sm" />
        </Button>
        {item.link ? (
          <>
            <Button variant="ghost" size="icon-sm" aria-label={t('brands.menu.edit', { name })} onClick={onEdit} data-testid={`brand-menu-item-${item.key}-edit`}>
              <Icon icon={Pencil} size="sm" />
            </Button>
            <Button variant="ghost" size="icon-sm" aria-label={t('brands.menu.remove', { name })} onClick={onRemove} data-testid={`brand-menu-item-${item.key}-remove`}>
              <Icon icon={Trash2} size="sm" />
            </Button>
          </>
        ) : null}
      </span>
    </li>
  );
}

function MenuEditor({ menu, brandName, words, before, brandAllowIds }: { menu: Menu; brandName: string; words: Readonly<Record<string, string>> | undefined; before: readonly Item[]; brandAllowIds: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [items, setItems] = useState<Item[]>(menu.items);
  const [allowIds, setAllowIds] = useState(menu.allowIds);
  const [dragging, setDragging] = useState<number | null>(null);
  const [editing, setEditing] = useState<{ item: Item | null; at: number } | null>(null);
  const [saving, setSaving] = useState(false);
  const forPlan = menu.clientPlanId !== null;
  const dirty = JSON.stringify(items) !== JSON.stringify(menu.items) || allowIds !== menu.allowIds;
  const valid = items.every((i) => i.label.trim() !== '' && (!i.link || isHttps(i.link.url)));
  const linksPassIds = forPlan ? brandAllowIds : allowIds;
  const update = (at: number, item: Item) => setItems((current) => current.map((i, n) => (n === at ? item : i)));
  const save = async () => {
    setSaving(true);
    await change({
      tool: 'brands.menu.update',
      input: {
        brandId: menu.brandId,
        ...(menu.clientPlanId !== null ? { clientPlanId: menu.clientPlanId } : {}),
        items: items.map((i) => ({ ...i, label: i.label.trim() })),
        ...(forPlan ? {} : { allowIds }),
      },
      done: () => t('brands.menu.saved', { name: brandName }),
      refresh: ['brands.menu.get'],
    });
    setSaving(false);
  };
  return (
    <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
      <Card
        className="lg:col-span-2"
        title={t('brands.menu.items')}
        actions={
          <Button size="sm" onClick={() => setEditing({ item: null, at: items.length })} data-testid="brand-menu-add-link">
            <Icon icon={Plus} size="sm" />
            {t('brands.menu.addLink')}
          </Button>
        }
        data-testid="brand-menu-items"
      >
        <div className="flex flex-col gap-3 p-3">
          {items.length === 0 ? (
            <EmptyState icon={Link2} title={t('brands.menu.planEmpty')} />
          ) : (
            <ul className="flex flex-col rounded-md border border-border">
              {items.map((item, index) => (
                <ItemRow
                  key={item.key}
                  item={item}
                  index={index}
                  count={items.length}
                  dragging={dragging}
                  onDrag={setDragging}
                  onChange={(next) => update(index, next)}
                  onMove={(from, to) => setItems((current) => move(current, from, to))}
                  onEdit={() => setEditing({ item, at: index })}
                  onRemove={() => setItems((current) => current.filter((_, n) => n !== index))}
                />
              ))}
            </ul>
          )}
          {forPlan ? (
            brandAllowIds ? null : <p className="text-small text-text-muted">{t('brands.menu.allowIdsOffPlan')}</p>
          ) : (
            <label className="flex items-start gap-2 border-t border-border pt-3 text-body text-text">
              <Switch checked={allowIds} onCheckedChange={setAllowIds} aria-label={t('brands.menu.allowIds')} data-testid="brand-menu-allow-ids" />
              {t('brands.menu.allowIds')}
            </label>
          )}
          {valid ? null : <Notice tone="warning" title={t('brands.menu.invalid')} />}
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              disabled={!dirty || saving}
              onClick={() => {
                setItems(menu.items);
                setAllowIds(menu.allowIds);
              }}
              data-testid="brand-menu-discard"
            >
              {t('brands.menu.discard')}
            </Button>
            <Button variant="primary" disabled={!dirty || !valid || saving} onClick={() => void save()} data-testid="brand-menu-save">
              {t('brands.menu.save')}
            </Button>
          </div>
        </div>
      </Card>
      <MenuPreview items={[...before, ...items]} words={words} />
      {editing ? (
        <LinkDialog
          key={editing.item?.key ?? 'new'}
          open
          item={editing.item}
          allowIds={linksPassIds}
          onClose={() => setEditing(null)}
          onSave={(item) => {
            setItems((current) => (editing.item ? current.map((i, n) => (n === editing.at ? item : i)) : [...current, item]));
            setEditing(null);
          }}
        />
      ) : null}
    </div>
  );
}

export function BrandMenuSection() {
  const { t } = useApp();
  const brands = useToolQuery('brands.list', {});
  const [picked, setPicked] = useState<string | null>(null);
  const [planId, setPlanId] = useState<string>(BRAND_MENU);
  const list = brands.data?.brands ?? [];
  const brand = list.find((b) => b.id === picked) ?? list.find((b) => b.isDefault) ?? list[0];
  const plans = useToolQuery('client-plans.list', brand ? { brandId: brand.id } : null).data?.plans ?? [];
  const plan = plans.find((p) => p.id === planId);
  const menu = useToolQuery('brands.menu.get', brand ? { brandId: brand.id, ...(plan ? { clientPlanId: plan.id } : {}) } : null);
  const brandMenu = useToolQuery('brands.menu.get', brand && plan ? { brandId: brand.id } : null);
  return (
    <div className="flex flex-col gap-4" data-testid="brand-menu-settings">
      <SectionHeader title={t('settings.section.brand-menu')} />
      <ReadOnlyNotice />
      <Loaded query={brands}>
        {() =>
          !brand ? (
            <EmptyState icon={Palette} title={t('brands.empty')} />
          ) : (
            <>
              <div className="flex flex-wrap items-end gap-4">
                <label className="flex flex-col gap-1.5 text-body-medium text-text">
                  {t('brands.menu.brand')}
                  <Select
                    value={brand.id}
                    onValueChange={(id) => {
                      setPicked(id);
                      setPlanId(BRAND_MENU);
                    }}
                  >
                    <SelectTrigger className="w-64" aria-label={t('brands.menu.brand')} data-testid="brand-menu-brand">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {list.map((b) => (
                        <SelectItem key={b.id} value={b.id}>
                          {b.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </label>
                <label className="flex flex-col gap-1.5 text-body-medium text-text">
                  {t('brands.menu.for')}
                  <Select value={plan ? plan.id : 'brand'} onValueChange={(id) => setPlanId(id === 'brand' ? BRAND_MENU : id)}>
                    <SelectTrigger className="w-64" aria-label={t('brands.menu.for')} data-testid="brand-menu-plan">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="brand">{t('brands.menu.for.brand')}</SelectItem>
                      {plans.map((p) => (
                        <SelectItem key={p.id} value={p.id}>
                          {t('brands.menu.for.plan', { name: p.name })}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </label>
              </div>
              {plan ? null : <BrandMenuLayout brand={brand} />}
              <Loaded query={menu}>
                {(data) =>
                  plan && brandMenu.loading ? null : (
                    <MenuEditor
                      key={JSON.stringify(data)}
                      menu={data}
                      brandName={brand.name}
                      words={brand.words[brand.defaultLocale]}
                      before={plan ? (brandMenu.data?.items ?? []) : []}
                      brandAllowIds={plan ? (brandMenu.data?.allowIds ?? false) : data.allowIds}
                    />
                  )
                }
              </Loaded>
            </>
          )
        }
      </Loaded>
      <div className="border-t border-border pt-4">
        <MenuLayoutsSection />
      </div>
    </div>
  );
}

function BrandMenuLayout({ brand }: { brand: { id: string; layout: { kind: 'side' | 'top'; collapsed: boolean } } }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const refresh = ['brands.list', 'brands.menu.get'] as const;
  return (
    <div className="flex flex-wrap items-center gap-4" data-testid="brand-menu-layout">
      <span className="text-body-medium text-text">{t('brands.layout')}</span>
      <Select value={brand.layout.kind} onValueChange={(kind) => void change({ tool: 'brands.layout.set', input: { brandId: brand.id, kind }, done: () => t('brands.layoutSaved'), refresh })}>
        <SelectTrigger className="w-44" aria-label={t('brands.layout')}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="side">{t('brands.layout.side')}</SelectItem>
          <SelectItem value="top">{t('brands.layout.top')}</SelectItem>
        </SelectContent>
      </Select>
      <label className="flex items-center gap-2 text-body text-text">
        <Switch
          checked={brand.layout.collapsed}
          aria-label={t('brands.collapsed')}
          onCheckedChange={(collapsed) => void change({ tool: 'brands.layout.set', input: { brandId: brand.id, kind: brand.layout.kind, collapsed }, done: () => t('brands.layoutSaved'), refresh })}
        />
        {t('brands.collapsed')}
      </label>
    </div>
  );
}

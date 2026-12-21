// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, TableCell, TableRow, Tag, Tooltip, cn } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { BookmarkPlus, ChevronDown, ChevronRight, Copy, Globe, Megaphone, MoreVertical, Pause, Pencil, Play, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { SaveAsTemplateDialog } from '../../shared/templates/save-as-template.tsx';
import { AD_READS, DeliveryChip, useAdCan, useAdMoney, useNetworkLabel, useObjectiveLabel, type AdCampaignRow } from './common.tsx';
import { NetworkMark, useFigureText, useFigureWords, type AdPeriod, type FigureKey } from './campaigns-parts.tsx';

const STRIP: readonly FigureKey[] = ['spend', 'leads', 'clicks', 'costPerLead', 'ctr', 'cpc', 'results', 'impressions', 'cpm'];

export const CAMPAIGN_COLUMNS = 9;

export function CampaignRow({ subAccountId, campaign: c, period, open, onToggle }: { subAccountId: string; campaign: AdCampaignRow; period: AdPeriod; open: boolean; onToggle: () => void }) {
  const { t, format } = useApp();
  const objective = useObjectiveLabel();
  const money = useAdMoney();
  const networkLabel = useNetworkLabel();
  const made = new Date(c.createdAt);
  const changed = new Date(c.updatedAt);
  return (
    <>
      <TableRow data-testid="ads-campaign-row" data-id={c.id} data-delivery={c.delivery}>
        <TableCell className="w-10 px-1 text-center">
          <Button variant="ghost" size="icon-sm" aria-expanded={open} aria-label={open ? t('ads.campaigns.hideFigures', { name: c.name }) : t('ads.campaigns.showFigures', { name: c.name })} onClick={onToggle} data-testid="ads-campaign-expand">
            <Icon icon={open ? ChevronDown : ChevronRight} size="sm" className={cn(!open && 'rtl:-scale-x-100')} />
          </Button>
        </TableCell>
        <TableCell className="max-w-56 py-2">
          <div className="flex min-w-0 flex-col gap-0.5">
            <Link
              to="/s/$subAccountId/marketing/ad-campaigns/$adCampaignId"
              params={{ subAccountId, adCampaignId: c.id }}
              title={c.name}
              className="truncate text-body-medium text-text hover:text-text-accent hover:underline"
              data-testid="ads-campaign-open"
            >
              {c.name}
            </Link>
            <NetworkMark network={c.network} />
          </div>
        </TableCell>
        <TableCell>
          <Tag>{objective(c.objective)}</Tag>
        </TableCell>
        <TableCell className="max-w-40 min-w-28 py-2 whitespace-normal">
          {c.budgetAt === 'ad-set' ? (
            <span className="text-small text-text-secondary">{t('ads.campaigns.budgetOnSets')}</span>
          ) : c.budget ? (
            <div className="flex flex-col">
              <span className="text-body-medium text-text tabular-nums">{money(c.budget.amountMicros, c.currency)}</span>
              <span className="text-small text-text-muted">{c.budget.kind === 'daily' ? t('ads.campaigns.daily') : t('ads.campaigns.lifetime')}</span>
            </div>
          ) : (
            <span className="text-body text-text-muted">{t('ads.campaigns.noBudget')}</span>
          )}
        </TableCell>
        <TableCell>
          {c.deliveryReason ? (
            <Tooltip label={c.deliveryReason}>
              <span className="inline-flex" tabIndex={0}>
                <DeliveryChip delivery={c.delivery} />
              </span>
            </Tooltip>
          ) : (
            <DeliveryChip delivery={c.delivery} />
          )}
        </TableCell>
        <TableCell className="py-2">
          <div className="flex flex-col">
            <span className="text-body text-text">{format.date(made)}</span>
            <span className="text-small text-text-muted">{format.time(made)}</span>
          </div>
        </TableCell>
        <TableCell className="py-2">
          <div className="flex flex-col">
            <span className="text-body text-text">{format.date(changed)}</span>
            <span className="text-small text-text-muted">{format.time(changed)}</span>
          </div>
        </TableCell>
        <TableCell>
          <Tooltip label={c.outside ? t('ads.campaigns.madeOutside', { network: networkLabel(c.network) }) : t('ads.campaigns.madeHere')}>
            <span className="inline-flex size-7 items-center justify-center rounded-sm border border-border bg-surface text-text-secondary" tabIndex={0} data-testid="ads-campaign-made" data-outside={c.outside}>
              <Icon icon={c.outside ? Globe : Megaphone} size="sm" />
              <span className="sr-only">{c.outside ? t('ads.campaigns.madeOutside', { network: networkLabel(c.network) }) : t('ads.campaigns.madeHere')}</span>
            </span>
          </Tooltip>
        </TableCell>
        <TableCell className="w-12 px-1 text-center">
          <RowMenu subAccountId={subAccountId} campaign={c} />
        </TableCell>
      </TableRow>
      {open ? (
        <TableRow className="hover:bg-surface" data-testid="ads-campaign-figures">
          <TableCell colSpan={CAMPAIGN_COLUMNS} className="h-auto max-w-none bg-surface-subtle px-4 py-3 whitespace-normal">
            <FigureStrip campaign={c} period={period} />
          </TableCell>
        </TableRow>
      ) : null}
    </>
  );
}

function FigureStrip({ campaign: c, period }: { campaign: AdCampaignRow; period: AdPeriod }) {
  const { t, format } = useApp();
  const words = useFigureWords();
  const text = useFigureText();
  const day = (d: string) => format.date(new Date(`${d}T12:00:00`));
  return (
    <div className="flex flex-col gap-3">
      <p className="text-small text-text-muted" data-testid="ads-campaign-figures-period">
        {t('ads.campaigns.figuresFor', { from: day(period.from), to: day(period.to) })}
      </p>
      <dl className="grid grid-cols-3 gap-x-6 gap-y-3 sm:grid-cols-5 xl:grid-cols-9">
        {STRIP.map((key) => (
          <div key={key} className="flex min-w-24 flex-col gap-0.5" data-figure={key}>
            <dt className="text-small whitespace-nowrap text-text-secondary">{words.label(key)}</dt>
            <dd className="text-body-strong text-text tabular-nums">{text(c.figures, c.currency, key)}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

function RowMenu({ subAccountId, campaign: c }: { subAccountId: string; campaign: AdCampaignRow }) {
  const { t } = useApp();
  const can = useAdCan();
  const act = useAct();
  const navigate = useNavigate();
  const networkLabel = useNetworkLabel();
  const [template, setTemplate] = useState(false);
  const [removing, setRemoving] = useState(false);
  const remove = () => void act({ tool: 'ad-campaigns.delete', input: { id: c.id }, done: (r) => t('ads.campaigns.deleted', { name: r.name }), refresh: AD_READS, undoable: false });
  const canPause = (c.delivery === 'active' || c.delivery === 'in-review') && can('ad-campaigns.pause');
  const canResume = c.delivery === 'paused' && can('ad-campaigns.pause');
  const pause = (paused: boolean) =>
    void act({ tool: 'ad-campaigns.pause', input: { id: c.id, paused }, done: (r) => (paused ? t('ads.campaigns.paused', { name: r.name }) : t('ads.campaigns.resumed', { name: r.name })), refresh: AD_READS });
  return (
    <>
      <Menu>
        <MenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label={t('ads.campaigns.actions', { name: c.name })} data-testid="ads-campaign-menu">
            <Icon icon={MoreVertical} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent className="min-w-48">
          <MenuItem onSelect={() => void navigate({ to: '/s/$subAccountId/marketing/ad-campaigns/$adCampaignId', params: { subAccountId, adCampaignId: c.id } })} data-testid="ads-campaign-edit">
            <Icon icon={Pencil} size="sm" />
            {t('ads.campaigns.edit')}
          </MenuItem>
          {canPause ? (
            <MenuItem onSelect={() => pause(true)} data-testid="ads-campaign-pause">
              <Icon icon={Pause} size="sm" />
              {t('ads.campaigns.pause')}
            </MenuItem>
          ) : null}
          {canResume ? (
            <MenuItem onSelect={() => pause(false)} data-testid="ads-campaign-resume">
              <Icon icon={Play} size="sm" />
              {t('ads.campaigns.resume')}
            </MenuItem>
          ) : null}
          {can('ad-campaigns.duplicate') ? (
            <MenuItem onSelect={() => void act({ tool: 'ad-campaigns.duplicate', input: { id: c.id }, done: (r) => t('ads.campaigns.duplicated', { name: r.name }), refresh: AD_READS })} data-testid="ads-campaign-duplicate">
              <Icon icon={Copy} size="sm" />
              {t('ads.campaigns.duplicate')}
            </MenuItem>
          ) : null}
          {can('ad-templates.create') ? (
            <MenuItem onSelect={() => setTemplate(true)} data-testid="ads-campaign-template">
              <Icon icon={BookmarkPlus} size="sm" />
              {t('ads.campaigns.saveTemplate')}
            </MenuItem>
          ) : null}
          {can('ad-campaigns.delete') ? (
            <MenuItem onSelect={() => setRemoving(true)} data-testid="ads-campaign-delete">
              <Icon icon={Trash2} size="sm" />
              {t('ads.campaigns.delete')}
            </MenuItem>
          ) : null}
        </MenuContent>
      </Menu>
      {template ? <TemplateDialog campaign={c} onClose={() => setTemplate(false)} /> : null}
      <Dialog open={removing} onOpenChange={setRemoving}>
        <DialogContent
          title={t('ads.campaigns.deleteTitle', { name: c.name })}
          description={c.delivery === 'draft' ? t('ads.campaigns.deleteDraft') : t('ads.campaigns.deleteLive', { network: networkLabel(c.network) })}
          closeLabel={t('shell.close')}
          data-testid="ads-campaign-delete-dialog"
        >
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setRemoving(false)}>
              {t('records.cancel')}
            </Button>
            <Button
              variant="danger"
              onClick={() => {
                setRemoving(false);
                remove();
              }}
              data-testid="ads-campaign-delete-confirm"
            >
              {t('ads.campaigns.delete')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}

function TemplateDialog({ campaign: c, onClose }: { campaign: AdCampaignRow; onClose: () => void }) {
  const { t } = useApp();
  const templates = useToolQuery('ad-templates.list', {});
  const [category, setCategory] = useState('');
  const [tags, setTags] = useState('');
  const tagList = [...new Set(tags.split(',').map((s) => s.trim()).filter(Boolean))];
  return (
    <SaveAsTemplateDialog
      open
      onClose={onClose}
      defaultName={c.name}
      tool="ad-templates.create"
      input={(name) => ({ adCampaignId: c.id, name, ...(category.trim() ? { category: category.trim() } : {}), ...(tagList.length ? { tags: tagList } : {}) })}
      refresh={AD_READS}
      testPrefix="ads-template"
    >
      <FieldRow label={t('ads.campaigns.templateCategory')} htmlFor="ads-template-category">
        <Input id="ads-template-category" value={category} maxLength={60} list="ads-template-categories" placeholder={t('ads.campaigns.templateCategoryHint')} onChange={(e) => setCategory(e.target.value)} data-testid="ads-template-category" />
        <datalist id="ads-template-categories">
          {(templates.data?.categories ?? []).map((k) => (
            <option key={k.name} value={k.name} />
          ))}
        </datalist>
      </FieldRow>
      <FieldRow label={t('ads.campaigns.templateTags')} htmlFor="ads-template-tags">
        <Input id="ads-template-tags" value={tags} placeholder={t('ads.campaigns.templateTagsHint')} onChange={(e) => setTags(e.target.value)} data-testid="ads-template-tags" />
        {tagList.length ? (
          <div className="flex flex-wrap gap-1 pt-1">
            {tagList.map((tag) => (
              <Tag key={tag}>{tag}</Tag>
            ))}
          </div>
        ) : null}
      </FieldRow>
    </SaveAsTemplateDialog>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Ellipsis } from 'lucide-react';
import { Fragment, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { routeOfKind } from '../../records/routes.ts';
import { ReadNotice, useSettingsChange } from '../../settings/access.tsx';
import { REPORT_READS, type Dashboard, type Period, type Widget } from './types.ts';
import { isUnsaved, useEdit, widgetOn } from './unsaved.ts';

const NONE = 'none';
const counts = (widget: Widget) => widget.metric !== null && !['heading', 'text', 'image', 'embed', 'upcoming-bookings', 'unread-conversations', 'my-tasks', 'low-stock'].includes(widget.type);

export interface ArrangeItem {
  label: string;
  testId: string;
  disabled: boolean;
  onSelect: () => void;
  separated?: boolean;
}

export function WidgetMenu({ dashboard, widget, period, title: given, arrange = [] }: { dashboard: Dashboard; widget: Widget; period: Period; title: string; arrange?: readonly ArrangeItem[] }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const metrics = useToolQuery('metrics.list', {});
  const title = widget.title ?? metrics.data?.metrics.find((m) => m.key === widget.metric)?.name ?? given;
  const [open, setOpen] = useState<'records' | 'edit' | null>(null);
  const editable = dashboard.access !== 'view';
  const edit = useEdit(dashboard);
  if (!editable && !counts(widget)) return null;
  const remove = () =>
    void edit((saved) => {
      const gone = widgetOn(saved, dashboard, widget).id;
      return change({
        tool: 'dashboards.update',
        input: { id: saved.id, version: saved.version, widgets: saved.widgets.filter((w) => w.id !== gone).map((w) => ({ id: w.id, type: w.type, layout: w.layout })) },
        manage: false,
        refresh: REPORT_READS,
        done: () => t('money.report.widgetRemoved', { title }),
      });
    });
  return (
    <>
      <Menu>
        <MenuTrigger asChild>
          <Button size="icon-sm" variant="ghost" aria-label={t('money.report.widgetMenu', { title })} data-testid="widget-menu">
            <Icon icon={Ellipsis} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent align="end">
          {arrange.map((item) => (
            <Fragment key={item.testId}>
              {item.separated ? <MenuSeparator /> : null}
              <MenuItem disabled={item.disabled} onSelect={item.onSelect} data-testid={item.testId}>
                {item.label}
              </MenuItem>
            </Fragment>
          ))}
          {arrange.length ? <MenuSeparator /> : null}
          {counts(widget) ? (
            <MenuItem onSelect={() => setOpen('records')} data-testid="widget-records">
              {t('money.report.recordsBehind')}
            </MenuItem>
          ) : null}
          {editable ? (
            <>
              <MenuItem onSelect={() => setOpen('edit')} data-testid="widget-edit">
                {t('money.report.editWidget')}
              </MenuItem>
              <MenuItem onSelect={remove} data-testid="widget-remove">
                {t('money.report.removeWidget')}
              </MenuItem>
            </>
          ) : null}
        </MenuContent>
      </Menu>
      {open === 'records' ? <RecordsDialog dashboard={dashboard} widget={widget} period={period} title={title} onClose={() => setOpen(null)} /> : null}
      {open === 'edit' ? <EditWidgetDialog dashboard={dashboard} widget={widget} title={title} onClose={() => setOpen(null)} /> : null}
    </>
  );
}

function RecordsDialog({ dashboard, widget, period, title, onClose }: { dashboard: Dashboard; widget: Widget; period: Period; title: string; onClose: () => void }) {
  const { t, format } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const query = useToolQuery('metrics.records', {
    ...(isUnsaved(dashboard) ? (widget.metric ? { metric: widget.metric, ...(widget.dateBy && widget.metric.startsWith('calendars.') ? { dateBy: widget.dateBy } : {}) } : {}) : { dashboardId: dashboard.id, widgetId: widget.id }),
    period: widget.period ?? period,
    limit: 100,
  });
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.report.recordsOf', { title })} closeLabel={t('shell.close')} data-testid="widget-records-dialog">
        {query.error ? <ReadNotice title={t('money.readError')} error={query.error} /> : null}
        {!query.data && !query.error ? <Skeleton className="h-32 w-full" /> : null}
        {query.data ? (
          <div className="flex flex-col gap-2">
            <p className="text-small text-text-muted" data-testid="widget-records-count">
              {t('money.report.recordsCount', { count: format.number(query.data.count) })}
            </p>
            <ul className="flex max-h-80 flex-col divide-y divide-border overflow-y-auto">
              {query.data.records.map((r) => {
                const route = routeOfKind(r.kind);
                return (
                  <li key={`${r.kind}-${r.id}`} className="py-2 text-body" data-testid="widget-record">
                    {route && subAccountId ? (
                      <Link to={route} params={{ subAccountId, recordId: r.id }} className="text-text-accent hover:underline">
                        {r.name}
                      </Link>
                    ) : (
                      <span className="text-text">{r.name}</span>
                    )}
                  </li>
                );
              })}
            </ul>
            {query.data.cursor ? <p className="text-small text-text-muted">{t('money.report.recordsMore')}</p> : null}
          </div>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}

function EditWidgetDialog({ dashboard, widget, title, onClose }: { dashboard: Dashboard; widget: Widget; title: string; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const metrics = useToolQuery('metrics.list', {});
  const spec = metrics.data?.metrics.find((m) => m.key === widget.metric);
  const [name, setName] = useState(widget.title ?? '');
  const [compare, setCompare] = useState(widget.compare);
  const [riseIsGood, setRiseIsGood] = useState(widget.riseIsGood);
  const [dateBy, setDateBy] = useState(widget.dateBy ?? 'appointment');
  const byDay = spec?.dateBy.includes('appointment');
  const [breakdown, setBreakdown] = useState(widget.breakdowns[0] ?? NONE);
  const [error, setError] = useState<ToolCallError | null>(null);
  const edit = useEdit(dashboard);
  const save = async () => {
    setError(null);
    const done = await edit((saved) => change({
      tool: 'dashboards.widgets.update',
      input: {
        dashboardId: saved.id,
        widgetId: widgetOn(saved, dashboard, widget).id,
        version: saved.version,
        title: name.trim(),
        ...(counts(widget) ? { compare, riseIsGood, ...(byDay ? { dateBy } : {}), breakdowns: breakdown === NONE ? [] : [breakdown] } : {}),
      },
      manage: false,
      refresh: REPORT_READS,
      done: () => t('money.report.widgetSaved', { title: name.trim() || title }),
      onError: (refused) => {
        setError(refused);
        return true;
      },
    }));
    if (done?.ok) onClose();
  };
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.report.editWidget')} closeLabel={t('shell.close')} data-testid="widget-edit-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={t('money.report.refused')} description={error.message} /> : null}
          <FieldRow label={t('money.report.title')} htmlFor="edit-widget-title">
            <Input id="edit-widget-title" value={name} placeholder={title} onChange={(e) => setName(e.target.value)} data-testid="edit-widget-title" />
          </FieldRow>
          {counts(widget) ? (
            <>
              {spec && spec.breakdowns.length > 0 && widget.type !== 'number' && widget.type !== 'line' ? (
                <FieldRow label={t('money.report.breakdown')} htmlFor="edit-widget-breakdown">
                  <Select value={breakdown} onValueChange={setBreakdown}>
                    <SelectTrigger id="edit-widget-breakdown" data-testid="edit-widget-breakdown">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={NONE}>{t('money.report.noBreakdown')}</SelectItem>
                      {spec.breakdowns.map((b) => (
                        <SelectItem key={b} value={b}>
                          {spec.breakdownNames[b] ?? b}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
              ) : null}
              {byDay ? (
                <FieldRow label={t('money.appointments.dateBy')} htmlFor="edit-widget-date-by">
                  <Select value={dateBy} onValueChange={(v) => setDateBy(v === 'booked' ? 'booked' : 'appointment')}>
                    <SelectTrigger id="edit-widget-date-by" data-testid="edit-widget-date-by">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="appointment">{t('money.appointments.dateBy.appointment')}</SelectItem>
                      <SelectItem value="booked">{t('money.appointments.dateBy.booked')}</SelectItem>
                    </SelectContent>
                  </Select>
                </FieldRow>
              ) : null}
              <div className="flex items-center justify-between gap-3">
                <Label htmlFor="edit-widget-compare">{t('money.report.compare')}</Label>
                <Switch id="edit-widget-compare" checked={compare} onCheckedChange={setCompare} data-testid="edit-widget-compare" />
              </div>
              <div className="flex items-center justify-between gap-3">
                <Label htmlFor="edit-widget-rise">{t('money.report.riseIsGood')}</Label>
                <Switch id="edit-widget-rise" checked={riseIsGood} onCheckedChange={setRiseIsGood} />
              </div>
            </>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" data-testid="edit-widget-save">
              {t('money.report.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

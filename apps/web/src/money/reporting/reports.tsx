// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { ArrowLeft, Download, Ellipsis, Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { dateOf } from '@mados/shared/local-time';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useToast } from '../../shell/toasts.tsx';
import { errorOf, useAct } from '../common.tsx';
import { useMetricValue } from './charts.tsx';
import { CompareSelect } from './dashboard-part.tsx';
import { ReportSchedules } from './report-schedules.tsx';
import { ReportShareDialog } from './report-share.tsx';
import { PRESETS, REPORTS_READS, type Compare, type Preset, type ReportRun, type Section, type SectionResult, type WidgetType } from './types.ts';
import { WidgetCard } from './widgets.tsx';
import { CreateFooter } from '../../shared/create-dialog.tsx';

export type ReportScope = 'sub-account' | 'account';

const NONE = 'none';
const FIGURE_TYPES = ['number', 'line', 'bar', 'pie', 'table'] as const satisfies readonly WidgetType[];

const kept = (s: Section) => ({ id: s.id, kind: s.kind, ...(s.title !== null ? { title: s.title } : {}) });

export function ReportPage({ id, scope, onBack }: { id: string; scope: ReportScope; onBack: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const clients = api.session.subAccounts;
  const [clientIds, setClientIds] = useState<string[]>(() => clients.map((c) => c.id));
  const [override, setOverride] = useState<Preset | null>(null);
  const [compareTo, setCompareTo] = useState<Compare>('previous-period');
  const [adding, setAdding] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [sharing, setSharing] = useState(false);
  const read = useToolQuery('reports.get', { id });
  const report = read.data;
  const saved: Preset = report && 'preset' in report.period ? report.period.preset : 'last-month';
  const period = override ?? saved;
  const asked = { period: { preset: period }, ...(compareTo === 'previous-year' ? { compareTo } : {}) };
  const runInput = report ? { id, ...asked, ...(scope === 'account' ? { clientIds } : {}) } : null;
  const run = useToolQuery('reports.run', scope === 'account' && clientIds.length === 0 ? null : runInput);
  const editable = report !== undefined && report.access !== 'view';
  const dayIn = (at: string, before: number) => format.calendarDate(new Date(dateOf(Date.parse(at) - before, run.data?.timeZone ?? 'UTC')));

  const update = async (input: object, done: (r: ToolOutput<'reports.update'>) => string) => {
    if (!report) return null;
    return act({ tool: 'reports.update', input: { id, version: report.version, ...input }, refresh: REPORTS_READS, done });
  };
  const setSections = (sections: object[], done: string) => void update({ sections }, () => done);
  const choosePeriod = (next: Preset) => {
    if (editable && next !== saved) {
      setOverride(null);
      void update({ period: { preset: next } }, (r) => t('money.reports.periodSaved', { name: r.name, period: t(`money.report.preset.${next}` as MessageKey) }));
    } else setOverride(next);
  };
  const exportAs = async (format: 'pdf' | 'csv') => {
    try {
      const { data } = await api.change('reports.export', { format, reportId: id, ...asked });
      const link = await api.call('records.files.link', { fileId: data.fileId });
      window.open(link.url, '_blank', 'noopener');
      toast({ message: t('money.report.exported') });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  if (read.error && !report)
    return (
      <div className="flex flex-col gap-3">
        <BackButton onBack={onBack} />
        <Notice tone="danger" title={t('money.readError')} description={read.error.message} data-testid="report-error" />
      </div>
    );
  if (!report)
    return (
      <div className="flex flex-col gap-3" aria-busy="true">
        <Skeleton className="h-8 w-48" />
        <Skeleton className="h-32 w-full" />
      </div>
    );

  const sections = report.sections;
  const move = (index: number, by: -1 | 1) => {
    const next = [...sections];
    const [item] = next.splice(index, 1);
    if (!item) return;
    next.splice(index + by, 0, item);
    setSections(next.map(kept), t('money.reports.moved', { title: item.title ?? t(`money.reports.kind.${item.kind}` as MessageKey) }));
  };
  const remove = (section: Section) => setSections(sections.filter((s) => s.id !== section.id).map(kept), t('money.reports.removed', { title: section.title ?? t(`money.reports.kind.${section.kind}` as MessageKey) }));
  const retitle = (section: Section, title: string) => setSections(sections.map((s) => (s.id === section.id ? { ...kept(s), title } : kept(s))), t('money.reports.sectionSaved', { title }));

  return (
    <div className="flex flex-col gap-4" data-testid="report-page" data-name={report.name}>
      <div className="flex flex-wrap items-center gap-2">
        <BackButton onBack={onBack} />
        <h2 className="min-w-0 flex-1 basis-48 truncate text-title-sm text-text" data-testid="report-title">
          {report.name}
        </h2>
        {report.access === 'view' ? <Badge tone="neutral">{t('money.reports.viewOnly')}</Badge> : null}
        <span className="flex flex-wrap items-center gap-2">
          <Select value={period} onValueChange={(v) => choosePeriod(v as Preset)}>
            <SelectTrigger className="w-44" aria-label={t('money.report.period')} data-testid="report-run-period">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {PRESETS.map((p) => (
                <SelectItem key={p} value={p}>
                  {t(`money.report.preset.${p}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {scope === 'sub-account' ? (
            <Menu>
              <MenuTrigger asChild>
                <Button size="sm" data-testid="report-export">
                  <Icon icon={Download} size="sm" />
                  {t('money.report.export')}
                </Button>
              </MenuTrigger>
              <MenuContent>
                <MenuItem onSelect={() => void exportAs('pdf')} data-testid="report-export-pdf">
                  {t('money.report.exportPdf')}
                </MenuItem>
                <MenuItem onSelect={() => void exportAs('csv')} data-testid="report-export-csv">
                  {t('money.report.exportCsv')}
                </MenuItem>
              </MenuContent>
            </Menu>
          ) : null}
          {editable ? (
            <Menu>
              <MenuTrigger asChild>
                <Button size="icon-sm" variant="ghost" aria-label={t('money.report.menu', { name: report.name })} data-testid="report-menu">
                  <Icon icon={Ellipsis} size="sm" />
                </Button>
              </MenuTrigger>
              <MenuContent align="end">
                <MenuItem onSelect={() => setRenaming(true)} data-testid="report-rename">
                  {t('money.report.rename')}
                </MenuItem>
                {scope === 'sub-account' ? (
                  <MenuItem onSelect={() => setSharing(true)} data-testid="report-share">
                    {t('money.report.share')}
                  </MenuItem>
                ) : null}
                <MenuSeparator />
                <MenuItem
                  onSelect={() =>
                    void act({ tool: 'reports.delete', input: { id }, refresh: REPORTS_READS, done: (r) => t('money.report.deleted', { name: r.name }) }).then((gone) => (gone ? onBack() : undefined))
                  }
                  data-testid="report-delete"
                >
                  <Icon icon={Trash2} size="sm" className="text-danger" />
                  {t('money.report.delete')}
                </MenuItem>
              </MenuContent>
            </Menu>
          ) : null}
        </span>
      </div>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        {run.data ? (
          <p className="text-small text-text-muted" data-testid="report-span">
            {t('money.reports.span', { from: dayIn(run.data.period.from, 0), to: dayIn(run.data.period.to, 1) })}
            {scope === 'account' ? ` · ${t('money.report.zone', { zone: run.data.timeZone.replaceAll('_', ' ') })}` : null}
          </p>
        ) : null}
        <label className="flex items-center gap-2 text-body text-text">
          <Switch checked={report.compare} disabled={!editable} onCheckedChange={(on) => void update({ compare: on }, (r) => (on ? t('money.reports.compareOn', { name: r.name }) : t('money.reports.compareOff', { name: r.name })))} data-testid="report-compare" />
          {t('money.report.compare')}
        </label>
        {report.compare || sections.some((s) => s.widget?.compare) ? <CompareSelect value={compareTo} onChange={setCompareTo} /> : null}
      </div>
      {scope === 'account' ? <ClientChooser value={clientIds} onChange={setClientIds} /> : null}
      {run.error ? <Notice tone="danger" title={t('money.readError')} description={run.error.message} data-testid="report-run-error" /> : null}
      {sections.length === 0 ? (
        <Notice tone="info" title={t('money.reports.noSections')} data-testid="report-no-sections" />
      ) : (
        <ol className="flex flex-col gap-3" aria-label={t('money.reports.sections')}>
          {sections.map((s, i) => (
            <li key={s.id} className="relative flex flex-col gap-2" data-testid="report-section" data-kind={s.kind} data-title={s.title ?? ''}>
              <SectionView section={s} result={run.data?.sections.find((r) => r.sectionId === s.id) ?? null} perClient={scope === 'account' ? (run.data?.clients ?? []) : []} loading={run.data === undefined} />
              {editable ? <SectionTools section={s} first={i === 0} last={i === sections.length - 1} onMove={(by) => move(i, by)} onRemove={() => remove(s)} onRetitle={(title) => retitle(s, title)} /> : null}
            </li>
          ))}
        </ol>
      )}
      {editable ? (
        <div>
          <Button size="sm" onClick={() => setAdding(true)} data-testid="report-add-section">
            <Icon icon={Plus} size="sm" />
            {t('money.reports.addSection')}
          </Button>
        </div>
      ) : null}
      <ReportSchedules report={report} scope={scope} />
      {adding ? <AddSectionDialog onClose={() => setAdding(false)} onAdd={(section) => (setSections([...sections.map(kept), section], t('money.reports.added')), setAdding(false))} /> : null}
      {sharing ? <ReportShareDialog report={report} onClose={() => setSharing(false)} /> : null}
      {renaming ? <RenameDialog name={report.name} onClose={() => setRenaming(false)} onSave={(name) => void update({ name }, (r) => t('money.report.renamed', { name: r.name })).then((r) => r && setRenaming(false))} /> : null}
    </div>
  );
}

function BackButton({ onBack }: { onBack: () => void }) {
  const { t } = useApp();
  return (
    <Button size="sm" variant="ghost" onClick={onBack} data-testid="report-back">
      <Icon icon={ArrowLeft} size="sm" />
      {t('money.reports.all')}
    </Button>
  );
}

function ClientChooser({ value, onChange }: { value: readonly string[]; onChange: (ids: string[]) => void }) {
  const { t } = useApp();
  const api = useApi();
  const clients = api.session.subAccounts;
  return (
    <fieldset className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid="report-clients">
      <legend className="px-1 text-small-medium text-text-secondary">{t('money.schedules.clients')}</legend>
      <div className="flex flex-wrap gap-x-4 gap-y-2">
        {clients.map((c) => (
          <label key={c.id} className="flex items-center gap-1.5 text-body text-text">
            <Checkbox checked={value.includes(c.id)} onCheckedChange={(on) => onChange(on === true ? [...value, c.id] : value.filter((x) => x !== c.id))} data-testid={`report-client-${c.name}`} />
            {c.name}
          </label>
        ))}
      </div>
      {value.length === 0 ? <p className="text-small text-text-muted">{t('money.reports.chooseClients')}</p> : null}
    </fieldset>
  );
}

function SectionView({ section, result, perClient, loading }: { section: Section; result: SectionResult | null; perClient: ReportRun['clients']; loading: boolean }) {
  const { t } = useApp();
  const api = useApi();
  const show = useMetricValue();
  if (section.kind === 'heading') return <h3 className="min-h-control pe-10 pt-1 text-title-sm text-text">{section.title ?? section.text}</h3>;
  if (section.kind === 'text')
    return (
      <div className="flex min-h-control flex-col gap-1 pe-10">
        {section.title ? <h4 className="text-heading text-text">{section.title}</h4> : null}
        <p className="whitespace-pre-wrap text-body text-text-secondary">{section.text}</p>
      </div>
    );
  if (!section.widget) return null;
  const widget = { ...section.widget, title: section.title ?? section.widget.title };
  const figure = result ? { widgetId: widget.id, state: result.state, problem: result.problem, result: result.result, good: null, embed: null } : null;
  if (loading && !figure) return <Skeleton className="h-24 w-full" />;
  const names = new Map(api.session.subAccounts.map((c) => [c.id, c.name]));
  return (
    <div className="flex flex-col gap-2">
      <WidgetCard widget={widget} figure={figure} fill />
      {perClient.length > 0 ? (
        <Table aria-label={t('money.reports.byClient', { title: widget.title ?? '' })}>
          <TableHeader>
            <TableRow>
              <TableHead>{t('money.report.client')}</TableHead>
              <TableHead className="text-end">{t('money.report.value')}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {perClient.map((c) => {
              const own = c.sections.find((s) => s.sectionId === section.id);
              const r = own?.result ?? null;
              return (
                <TableRow key={c.clientId} data-testid="report-client-row" data-client={names.get(c.clientId) ?? c.clientId}>
                  <TableCell>{names.get(c.clientId) ?? c.clientId}</TableCell>
                  <TableCell className="text-end">
                    {r ? <Mono>{r.total.value === null && r.total.byCurrency.length ? r.total.byCurrency.map((m) => show(m.amountMicros, 'money', m.currency)).join(' · ') : show(r.total.value, r.unit, r.total.currency)}</Mono> : <span className="text-small text-text-muted">{own?.problem ?? '—'}</span>}
                  </TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      ) : null}
    </div>
  );
}

function SectionTools({ section, first, last, onMove, onRemove, onRetitle }: { section: Section; first: boolean; last: boolean; onMove: (by: -1 | 1) => void; onRemove: () => void; onRetitle: (title: string) => void }) {
  const { t } = useApp();
  const [editing, setEditing] = useState(false);
  const label = section.title ?? t(`money.reports.kind.${section.kind}` as MessageKey);
  return (
    <div className="absolute end-1.5 top-1.5">
      <Menu>
        <MenuTrigger asChild>
          <Button size="icon-sm" variant="ghost" aria-label={t('money.reports.sectionMenu', { title: label })} data-testid="section-menu">
            <Icon icon={Ellipsis} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent align="end">
          <MenuItem disabled={first} onSelect={() => onMove(-1)} data-testid="section-up">
            {t('money.reports.moveUp')}
          </MenuItem>
          <MenuItem disabled={last} onSelect={() => onMove(1)} data-testid="section-down">
            {t('money.reports.moveDown')}
          </MenuItem>
          <MenuItem onSelect={() => setEditing(true)} data-testid="section-rename">
            {t('money.reports.retitle')}
          </MenuItem>
          <MenuSeparator />
          <MenuItem onSelect={onRemove} data-testid="section-remove">
            {t('money.reports.remove')}
          </MenuItem>
        </MenuContent>
      </Menu>
      {editing ? <RenameDialog name={section.title ?? ''} title={t('money.reports.retitle')} onClose={() => setEditing(false)} onSave={(title) => (onRetitle(title), setEditing(false))} /> : null}
    </div>
  );
}

function RenameDialog({ name, title, onClose, onSave }: { name: string; title?: string; onClose: () => void; onSave: (name: string) => void }) {
  const { t } = useApp();
  const [value, setValue] = useState(name);
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={title ?? t('money.report.rename')} closeLabel={t('shell.close')} data-testid="rename-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (value.trim()) onSave(value.trim());
          }}
        >
          <FieldRow label={t('money.report.name')} htmlFor="rename-value">
            <Input id="rename-value" autoFocus value={value} onChange={(e) => setValue(e.target.value)} data-testid="rename-value" />
          </FieldRow>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={!value.trim()} data-testid="rename-save">
              {t('money.report.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function AddSectionDialog({ onClose, onAdd }: { onClose: () => void; onAdd: (section: object) => void }) {
  const { t } = useApp();
  const metrics = useToolQuery('metrics.list', {});
  const [kind, setKind] = useState<Section['kind']>('figure');
  const [type, setType] = useState<(typeof FIGURE_TYPES)[number]>('number');
  const [metric, setMetric] = useState('');
  const [breakdown, setBreakdown] = useState(NONE);
  const [title, setTitle] = useState('');
  const [text, setText] = useState('');
  const spec = metrics.data?.metrics.find((m) => m.key === metric);
  const ready = kind === 'figure' ? metric !== '' : kind === 'heading' ? title.trim() !== '' : text.trim() !== '';
  const add = () =>
    onAdd({
      kind,
      ...(title.trim() ? { title: title.trim() } : {}),
      ...(kind === 'text' ? { text: text.trim() } : {}),
      ...(kind === 'figure' ? { widget: { type, metric, compare: type === 'number', ...(breakdown !== NONE ? { breakdowns: [breakdown] } : {}) } } : {}),
    });
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('money.reports.addSection')} closeLabel={t('shell.close')} data-testid="section-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (ready) add();
          }}
        >
          <FieldRow label={t('money.reports.sectionKind')} htmlFor="section-kind">
            <Select value={kind} onValueChange={(v) => setKind(v as Section['kind'])}>
              <SelectTrigger id="section-kind" data-testid="section-kind">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {(['figure', 'heading', 'text'] as const).map((k) => (
                  <SelectItem key={k} value={k} data-testid={`section-kind-${k}`}>
                    {t(`money.reports.kind.${k}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          {kind === 'figure' ? (
            <>
              <FieldRow label={t('money.report.metric')} htmlFor="section-metric">
                <Select value={metric} onValueChange={(v) => (setMetric(v), setBreakdown(NONE))}>
                  <SelectTrigger id="section-metric" data-testid="section-metric">
                    <SelectValue placeholder={t('money.report.chooseMetric')} />
                  </SelectTrigger>
                  <SelectContent>
                    {(metrics.data?.metrics ?? []).map((m) => (
                      <SelectItem key={m.key} value={m.key} data-testid={`section-metric-${m.key}`}>
                        {m.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                {spec?.note ? <p className="pt-1 text-small text-text-muted">{spec.note}</p> : null}
              </FieldRow>
              <FieldRow label={t('money.report.widgetType')} htmlFor="section-type">
                <Select value={type} onValueChange={(v) => setType(v as (typeof FIGURE_TYPES)[number])}>
                  <SelectTrigger id="section-type" data-testid="section-type">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {FIGURE_TYPES.map((w) => (
                      <SelectItem key={w} value={w}>
                        {t(`money.report.widget.${w}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              {spec && spec.breakdowns.length > 0 && type !== 'number' && type !== 'line' ? (
                <FieldRow label={t('money.report.breakdown')} htmlFor="section-breakdown">
                  <Select value={breakdown} onValueChange={setBreakdown}>
                    <SelectTrigger id="section-breakdown">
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
            </>
          ) : null}
          {kind === 'text' ? (
            <FieldRow label={t('money.report.text')} htmlFor="section-text">
              <Textarea id="section-text" rows={4} value={text} onChange={(e) => setText(e.target.value)} data-testid="section-text" />
            </FieldRow>
          ) : null}
          <FieldRow label={t('money.report.title')} htmlFor="section-title">
            <Input id="section-title" value={title} onChange={(e) => setTitle(e.target.value)} data-testid="section-title" />
          </FieldRow>
          <CreateFooter onCancel={onClose} action={t('money.report.add')} disabled={!ready} testId="section-add" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

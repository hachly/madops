// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { Ellipsis, Plus } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsChange } from '../../settings/access.tsx';
import { SettingsList, SettingsSection } from '../../settings/section.tsx';
type Listed = ToolOutput<'metrics.list'>['metrics'][number];
type CustomMetric = NonNullable<Listed['custom']>;

const READS = ['metrics.list', 'dashboards.get'] as const;
const OVER = ['contact', 'company', 'opportunity', 'task', 'project', 'ticket', 'booking', 'product'] as const;
const OPS = ['ratio', 'sum', 'difference', 'product'] as const;
const ADDED = 'createdAt';
const DATES = new Set(['date', 'datetime']);
const SUMMABLE = new Set(['number', 'money', 'calculated']);
const STANDARD_MONEY: Partial<Record<string, { key: string; name: MessageKey }>> = { opportunity: { key: 'value', name: 'records.opportunity.field.value' }, product: { key: 'price', name: 'money.metric.price' } };

function useKinds(): { id: string; name: string }[] {
  const { t } = useApp();
  const objects = useToolQuery('custom-objects.list', {}).data?.objects ?? [];
  return [...OVER.map((id) => ({ id, name: t(`money.metric.over.${id}`) })), ...objects.map((o) => ({ id: o.kind, name: o.plural }))];
}

function useFields(over: string | null): Record<'addable' | 'dates', { key: string; name: string }[]> {
  const { t } = useApp();
  const fields = useToolQuery('custom-fields.list', over ? { kind: over } : null).data?.fields ?? [];
  const standard = over ? STANDARD_MONEY[over] : undefined;
  return { addable: [...(standard ? [{ key: standard.key, name: t(standard.name) }] : []), ...fields.filter((f) => SUMMABLE.has(f.type))], dates: fields.filter((f) => DATES.has(f.type)) };
}

function pairOf(formula: CustomMetric['formula']): [string, string] {
  const [a, b] = formula?.metrics ?? [];
  return [typeof a === 'string' ? a : '', typeof b === 'string' ? b : ''];
}

function tagOf(filter: unknown): string | null {
  const f = filter as { field?: unknown; op?: unknown; value?: unknown } | null;
  return f && f.field === 'tags' && f.op === 'is' && typeof f.value === 'string' ? f.value : null;
}

export function CustomMetricsSection() {
  const { t } = useApp();
  const query = useToolQuery('metrics.list', {});
  const [editing, setEditing] = useState<CustomMetric | 'new' | null>(null);
  const custom = (query.data?.metrics ?? []).flatMap((m) => (m.custom ? [m.custom] : []));
  return (
    <SettingsSection width="form" data-testid="custom-metrics">
      <SectionHeader
        title={t('settings.section.custom-metrics')}
        actions={
          <Button variant="primary" onClick={() => setEditing('new')} data-testid="custom-metric-new">
            <Icon icon={Plus} size="sm" />
            {t('money.metric.new')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      <SettingsList>
        {!query.data && !query.error ? <Skeleton className="m-4 h-24" /> : null}
        {custom.length ? (
          <ul className="flex flex-col divide-y divide-border" aria-label={t('settings.section.custom-metrics')}>
            {custom.map((m) => (
              <MetricRow key={`${m.id} ${m.version}`} metric={m} all={query.data?.metrics ?? []} onEdit={() => setEditing(m)} />
            ))}
          </ul>
        ) : null}
      </SettingsList>
      {editing ? <MetricDialog metric={editing === 'new' ? null : editing} all={query.data?.metrics ?? []} onClose={() => setEditing(null)} /> : null}
    </SettingsSection>
  );
}

function describe(m: CustomMetric, all: readonly Listed[], kindWord: string, field: string, date: string | undefined, t: ReturnType<typeof useApp>['t']): string {
  const nameOf = (key: string) => all.find((x) => x.key === key)?.name ?? key;
  const tag = tagOf(m.filter);
  const [first, second] = pairOf(m.formula);
  const base =
    m.kind === 'formula' && m.formula
      ? t(`money.metric.formula.${m.formula.op}` as MessageKey, { a: nameOf(first), b: nameOf(second) })
      : m.kind === 'sum'
        ? t('money.metric.sumOf', { field, kind: kindWord })
        : t('money.metric.countOf', { kind: kindWord });
  return [tag ? `${base} ${t('money.metric.taggedSuffix', { tag })}` : base, ...(date ? [t('money.metric.byDate', { date })] : [])].join(', ');
}

function MetricRow({ metric, all, onEdit }: { metric: CustomMetric; all: readonly Listed[]; onEdit: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const kinds = useKinds();
  const { addable, dates } = useFields(metric.over);
  const nameIn = (list: { key: string; name: string }[], key: string | null) => list.find((f) => f.key === key)?.name;
  return (
    <li className="flex items-start justify-between gap-2 px-4 py-3" data-testid="custom-metric" data-key={metric.key}>
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="text-body-medium text-text">{metric.name}</span>
          <span className="text-small text-text-muted">{describe(metric, all, kinds.find((k) => k.id === metric.over)?.name ?? '', nameIn(addable, metric.field) ?? '', nameIn(dates, metric.dateBy), t)}</span>
        </div>
        <span className="flex shrink-0 items-center gap-2">
          {metric.rebuild.status !== 'done' ? <Badge tone="warning">{t('money.metric.rebuilding')}</Badge> : null}
          <Menu>
            <MenuTrigger asChild>
              <Button size="icon-sm" variant="ghost" aria-label={t('money.metric.menu', { name: metric.name })} data-testid="custom-metric-menu">
                <Icon icon={Ellipsis} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent align="end">
              <MenuItem onSelect={onEdit} data-testid="custom-metric-edit">
                {t('money.metric.edit')}
              </MenuItem>
              <MenuItem
                onSelect={() => void change({ tool: 'metrics.custom.delete', input: { id: metric.id }, refresh: READS, done: () => t('money.metric.deleted', { name: metric.name }) })}
                data-testid="custom-metric-delete"
              >
                {t('money.metric.delete')}
              </MenuItem>
            </MenuContent>
          </Menu>
        </span>
    </li>
  );
}

function MetricDialog({ metric, all, onClose }: { metric: CustomMetric | null; all: readonly Listed[]; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(metric?.name ?? '');
  const [kind, setKind] = useState<CustomMetric['kind']>(metric?.kind ?? 'count');
  const [over, setOver] = useState(metric?.over ?? 'contact');
  const [field, setField] = useState(metric?.field ?? '');
  const [dateBy, setDateBy] = useState(metric?.dateBy ?? ADDED);
  const startTag = tagOf(metric?.filter ?? null);
  const [tag, setTag] = useState(startTag ?? '');
  const [op, setOp] = useState<(typeof OPS)[number]>(metric?.formula?.op ?? 'ratio');
  const [startA, startB] = pairOf(metric?.formula ?? null);
  const [a, setA] = useState(startA);
  const [b, setB] = useState(startB);
  const [error, setError] = useState<ToolCallError | null>(null);
  const kinds = useKinds();
  const { addable: summable, dates } = useFields(kind === 'formula' ? null : over);
  const keepsOtherFilter = metric !== null && metric.filter !== null && startTag === null;
  const others = all.filter((m) => m.key !== metric?.key);
  const ready = name.trim() !== '' && (kind === 'formula' ? a !== '' && b !== '' : kind === 'sum' ? field !== '' : true);
  const save = async () => {
    setError(null);
    const filter = tag.trim() ? { filter: { field: 'tags', op: 'is', value: tag.trim() } } : keepsOtherFilter ? {} : metric ? { filter: null } : {};
    const values =
      kind === 'formula' ? { name: name.trim(), formula: { op, metrics: [a, b] } } : { name: name.trim(), dateBy, ...(kind === 'sum' ? { field } : {}), ...filter };
    const done = await change({
      tool: metric ? 'metrics.custom.update' : 'metrics.custom.create',
      input: metric ? { id: metric.id, version: metric.version, ...values } : { ...values, kind, ...(kind === 'formula' ? {} : { over }) },
      refresh: READS,
      done: () => (metric ? t('money.metric.saved', { name: name.trim() }) : t('money.metric.created', { name: name.trim() })),
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done.ok) onClose();
  };
  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={metric ? t('money.metric.edit') : t('money.metric.new')} closeLabel={t('shell.close')} data-testid="custom-metric-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error && !error.body.fields?.length ? <Notice tone="danger" title={t('money.report.refused')} description={error.message} /> : null}
          <FieldRow label={t('money.metric.name')} htmlFor="metric-name" error={fieldError('name')}>
            <Input id="metric-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="metric-name" />
          </FieldRow>
          <FieldRow label={t('money.metric.kind')} htmlFor="metric-kind">
            <Select value={kind} disabled={metric !== null} onValueChange={(v) => setKind(v as CustomMetric['kind'])}>
              <SelectTrigger id="metric-kind" data-testid="metric-kind">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {(['count', 'sum', 'formula'] as const).map((k) => (
                  <SelectItem key={k} value={k}>
                    {t(`money.metric.kind.${k}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          {kind === 'formula' ? (
            <>
              <FieldRow label={t('money.metric.first')} htmlFor="metric-a" error={fieldError('formula')}>
                <MetricSelect id="metric-a" value={a} onChange={setA} options={others} />
              </FieldRow>
              <FieldRow label={t('money.metric.op')} htmlFor="metric-op">
                <Select value={op} onValueChange={(v) => setOp(v as (typeof OPS)[number])}>
                  <SelectTrigger id="metric-op" data-testid="metric-op">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {OPS.map((o) => (
                      <SelectItem key={o} value={o}>
                        {t(`money.metric.op.${o}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              <FieldRow label={t('money.metric.second')} htmlFor="metric-b">
                <MetricSelect id="metric-b" value={b} onChange={setB} options={others} />
              </FieldRow>
            </>
          ) : (
            <>
              <FieldRow label={t('money.metric.overLabel')} htmlFor="metric-over" error={fieldError('over')}>
                <Select value={over} disabled={metric !== null} onValueChange={(v) => (setOver(v), setField(''), setDateBy(ADDED))}>
                  <SelectTrigger id="metric-over" data-testid="metric-over">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {kinds.map((k) => (
                      <SelectItem key={k.id} value={k.id}>
                        {k.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              {kind === 'sum' ? (
                <FieldRow label={t('money.metric.field')} htmlFor="metric-field" error={fieldError('field')}>
                  <Select value={field} onValueChange={setField}>
                    <SelectTrigger id="metric-field" data-testid="metric-field">
                      <SelectValue placeholder={summable.length ? t('money.metric.chooseField') : t('money.metric.noSummable')} />
                    </SelectTrigger>
                    <SelectContent>
                      {summable.map((f) => (
                        <SelectItem key={f.key} value={f.key}>
                          {f.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
              ) : null}
              {dates.length || dateBy !== ADDED ? (
                <FieldRow label={t('money.metric.dateBy')} htmlFor="metric-date" error={fieldError('dateBy')}>
                  <Select value={dateBy} onValueChange={setDateBy}>
                    <SelectTrigger id="metric-date" data-testid="metric-date">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {[{ key: ADDED, name: t('money.metric.dateBy.added') }, ...dates].map((d) => (
                        <SelectItem key={d.key} value={d.key}>
                          {d.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
              ) : null}
              <FieldRow label={t('money.metric.tag')} htmlFor="metric-tag" error={fieldError('filter')}>
                <Input id="metric-tag" value={tag} placeholder={keepsOtherFilter ? t('money.metric.keepsFilter') : t('money.metric.anyTag')} onChange={(e) => setTag(e.target.value)} data-testid="metric-tag" />
              </FieldRow>
            </>
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={!ready} data-testid="custom-metric-save">
              {metric ? t('money.report.save') : t('money.report.create')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function MetricSelect({ id, value, onChange, options }: { id: string; value: string; onChange: (v: string) => void; options: readonly Listed[] }) {
  const { t } = useApp();
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger id={id} data-testid={id}>
        <SelectValue placeholder={t('money.report.chooseMetric')} />
      </SelectTrigger>
      <SelectContent>
        {options.map((m) => (
          <SelectItem key={m.key} value={m.key}>
            {m.name}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

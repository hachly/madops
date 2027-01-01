// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Stat, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { Copy, Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { PROJECT_READS, PartHeader } from '../common.tsx';
import { FontsCard } from './fonts.tsx';
import type { Project } from '../types.ts';
import { DesignGallery, type DesignStarter } from '../design-gallery.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { plainKey } from '../../shared/plain-key.ts';

const TOKEN_NAMES: Readonly<Record<string, MessageKey>> = {
  'colour.primary': 'sites.design.primary',
  'colour.accent': 'sites.design.accent',
  'colour.background': 'sites.design.page',
  'colour.text': 'sites.design.text',
  'colour.button-text': 'sites.design.buttonText',
  'font.heading': 'sites.design.headingFont',
  'font.body': 'sites.design.bodyFont',
  'radius.button': 'sites.design.buttonCorners',
  'button.radius': 'sites.design.buttonCorners',
};

const onErrorInto = (set: (e: ToolCallError | null) => void) => (refused: ToolCallError) => {
  set(refused);
  return true;
};

export function StylesPart({ project }: { project: Project }) {
  const { t } = useApp();
  const act = useAct();
  const [tokens, setTokens] = useState<Record<string, string>>(project.styles.tokens);
  const [css, setCss] = useState(project.styles.css);
  const [error, setError] = useState<ToolCallError | null>(null);
  const pick = (starter: DesignStarter) =>
    void act({ tool: 'sites.styles.update', input: { projectId: project.id, expectedVersion: project.version, tokens: starter.siteTokens }, done: () => t('sites.gallery.applied', { name: starter.name }), refresh: PROJECT_READS, onError: onErrorInto(setError) });
  const changedTokens = Object.fromEntries(Object.entries(tokens).filter(([k, v]) => project.styles.tokens[k] !== v));
  const dirty = Object.keys(changedTokens).length > 0 || css !== project.styles.css;
  const save = () =>
    void act({
      tool: 'sites.styles.update',
      input: { projectId: project.id, expectedVersion: project.version, ...(Object.keys(changedTokens).length > 0 ? { tokens: changedTokens } : {}), ...(css !== project.styles.css ? { css } : {}) },
      done: () => t('sites.styles.saved'),
      refresh: PROJECT_READS,
      onError: onErrorInto(setError),
    });
  return (
    <section className="flex max-w-3xl flex-col gap-4" data-testid="part-styles-view">
      <PartHeader title={t('sites.styles.title')} />
      <DesignGallery busy={false} testId="site-design-gallery" onPick={pick} />
      {error?.beyond('tokens') ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.beyond('tokens')} /> : null}
      <Card title={t('sites.styles.tokens')}>
        <div className="flex flex-col gap-1 p-3">
          {Object.keys(tokens)
            .sort()
            .map((name) => {
              const value = tokens[name] ?? '';
              const colour = /^#[0-9a-f]{6}$/i.test(value);
              const key = TOKEN_NAMES[name];
              const label = key ? t(key) : plainKey(name.replace(/[.-]/g, ' '));
              return (
                <FieldRow key={name} label={label} htmlFor={`token-${name}`} error={error?.fieldMessage(`tokens.${name}`) ?? null}>
                  <div className="flex items-center gap-2">
                    {colour ? <input type="color" aria-label={label} value={value} onChange={(e) => setTokens({ ...tokens, [name]: e.target.value })} className="size-control shrink-0 cursor-pointer rounded-md border border-border bg-surface" /> : null}
                    <Input id={`token-${name}`} className="font-mono" value={value} onChange={(e) => setTokens({ ...tokens, [name]: e.target.value })} />
                  </div>
                </FieldRow>
              );
            })}
        </div>
      </Card>
      <Card title={t('sites.styles.css')}>
        <div className="p-3">
          <Textarea aria-label={t('sites.styles.css')} rows={8} className="font-mono" value={css} onChange={(e) => setCss(e.target.value)} data-testid="styles-css" />
        </div>
      </Card>
      <div className="flex justify-end">
        <Button variant="primary" disabled={!dirty} onClick={save} data-testid="styles-save">
          {t('records.save')}
        </Button>
      </div>
      <FontsCard project={project} />
    </section>
  );
}

interface ScriptRow {
  name: string;
  placement: 'head' | 'body';
  code: string;
  purpose: 'necessary' | 'preferences' | 'analytics' | 'marketing' | null;
  tracking: boolean;
}

const PURPOSES = ['necessary', 'preferences', 'analytics', 'marketing'] as const;

export function CodePart({ project }: { project: Project }) {
  const { t } = useApp();
  const read = useToolQuery('sites.code.get', { projectId: project.id });
  if (read.error) return <ReadNotice title={t('sites.list.readError')} error={read.error} />;
  if (!read.data) return <Skeleton className="h-row w-full" />;
  return <CodeEditor key={project.id} project={project} css={read.data.css} scripts={read.data.scripts} />;
}

function CodeEditor({ project, css: savedCss, scripts: savedScripts }: { project: Project; css: string; scripts: ScriptRow[] }) {
  const { t } = useApp();
  const act = useAct();
  const [css, setCss] = useState(savedCss);
  const [scripts, setScripts] = useState<ScriptRow[]>(savedScripts);
  const [error, setError] = useState<ToolCallError | null>(null);
  const dirty = css !== savedCss || JSON.stringify(scripts) !== JSON.stringify(savedScripts);
  const set = (i: number, next: Partial<ScriptRow>) => setScripts(scripts.map((s, j) => (j === i ? { ...s, ...next } : s)));
  const save = () =>
    void act({
      tool: 'sites.code.update',
      input: { projectId: project.id, expectedVersion: project.version, css, scripts: scripts.map((s) => ({ name: s.name, placement: s.placement, code: s.code, ...(s.purpose ? { purpose: s.purpose } : {}), tracking: s.tracking })) },
      done: () => t('sites.code.saved'),
      refresh: [...PROJECT_READS, 'sites.code.get'],
      onError: onErrorInto(setError),
    });
  return (
    <section className="flex max-w-3xl flex-col gap-4" data-testid="part-code-view">
      <PartHeader title={t('sites.code.title')} />
      {error ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
      <Card title={t('sites.code.css')}>
        <div className="p-3">
          <Textarea aria-label={t('sites.code.css')} rows={6} className="font-mono" value={css} onChange={(e) => setCss(e.target.value)} />
        </div>
      </Card>
      <Card
        title={t('sites.code.scripts')}
        actions={
          <Button size="sm" variant="ghost" onClick={() => setScripts([...scripts, { name: t('sites.code.newScript'), placement: 'head', code: '', purpose: null, tracking: false }])} data-testid="add-script">
            <Icon icon={Plus} size="sm" />
            {t('sites.code.addScript')}
          </Button>
        }
      >
        <div className="flex flex-col divide-y divide-border">
          {scripts.map((s, i) => (
            <div key={i} className="flex flex-col gap-1 p-3" data-testid="script-row">
              <div className="flex items-center gap-2">
                <Input aria-label={t('sites.code.scriptName')} value={s.name} onChange={(e) => set(i, { name: e.target.value })} />
                <Button size="icon-sm" variant="ghost" aria-label={t('sites.code.removeScript', { name: s.name })} onClick={() => setScripts(scripts.filter((_, j) => j !== i))}>
                  <Icon icon={Trash2} size="sm" />
                </Button>
              </div>
              <div className="flex flex-wrap gap-2">
                <Select value={s.placement} onValueChange={(value) => set(i, { placement: value as ScriptRow['placement'] })}>
                  <SelectTrigger className="w-36" aria-label={t('sites.code.placement')}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="head">{t('sites.code.head')}</SelectItem>
                    <SelectItem value="body">{t('sites.code.body')}</SelectItem>
                  </SelectContent>
                </Select>
                <Select value={s.purpose ?? 'unset'} onValueChange={(value) => set(i, { purpose: value === 'unset' ? null : (value as ScriptRow['purpose']) })}>
                  <SelectTrigger className="w-44" aria-label={t('sites.code.purpose')}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="unset">{t('sites.code.purposeUnset')}</SelectItem>
                    {PURPOSES.map((p) => (
                      <SelectItem key={p} value={p}>
                        {t(`sites.code.purpose.${p}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <label className="flex items-center gap-2 text-small text-text-secondary">
                  <Switch checked={s.tracking} onCheckedChange={(on) => set(i, { tracking: on })} />
                  {t('sites.code.tracking')}
                </label>
              </div>
              <Textarea aria-label={t('sites.code.script')} rows={4} className="font-mono" value={s.code} onChange={(e) => set(i, { code: e.target.value })} />
            </div>
          ))}
        </div>
      </Card>
      <div className="flex justify-end">
        <Button variant="primary" disabled={!dirty} onClick={save} data-testid="code-save">
          {t('records.save')}
        </Button>
      </div>
    </section>
  );
}

export function RedirectsPart({ project }: { project: Project }) {
  const { t } = useApp();
  const act = useAct();
  const read = useToolQuery('sites.redirects.list', { projectId: project.id });
  const redirects = read.data?.redirects;
  const error = read.error;
  const [from, setFrom] = useState('');
  const [to, setTo] = useState('');
  const [permanent, setPermanent] = useState(true);
  const [problem, setProblem] = useState<ToolCallError | null>(null);
  const add = async () => {
    const done = await act({ tool: 'sites.redirects.set', input: { projectId: project.id, from: from.trim(), to: to.trim(), permanent }, done: () => t('sites.redirects.added'), refresh: [...PROJECT_READS, 'sites.redirects.list'], onError: onErrorInto(setProblem) });
    if (done) {
      setFrom('');
      setTo('');
      setProblem(null);
    }
  };
  return (
    <section className="flex max-w-3xl flex-col gap-4" data-testid="part-redirects-view">
      <PartHeader title={t('sites.redirects.title')} />
      {error ? <Notice tone="danger" title={t('sites.list.readError')} description={error.message} /> : null}
      <form
        className="flex flex-col gap-2 rounded-md border border-border p-3 sm:flex-row sm:items-end"
        onSubmit={(e) => {
          e.preventDefault();
          if (from.trim() && to.trim()) void add();
        }}
      >
        <label className="flex flex-1 flex-col gap-1 text-small text-text-muted">
          {t('sites.redirects.from')}
          <Input className="font-mono" value={from} onChange={(e) => setFrom(e.target.value)} placeholder={t('sites.redirects.fromHint')} data-testid="redirect-from" />
        </label>
        <label className="flex flex-1 flex-col gap-1 text-small text-text-muted">
          {t('sites.redirects.to')}
          <Input className="font-mono" value={to} onChange={(e) => setTo(e.target.value)} placeholder={t('sites.redirects.toHint')} data-testid="redirect-to" />
        </label>
        <label className="flex items-center gap-2 pb-2 text-small text-text-secondary">
          <Switch checked={permanent} onCheckedChange={setPermanent} />
          {t('sites.redirects.permanent')}
        </label>
        <Button type="submit" disabled={!from.trim() || !to.trim()} data-testid="redirect-add">
          {t('sites.redirects.add')}
        </Button>
      </form>
      {problem ? <Notice tone="danger" title={t('sites.page.notSaved')} description={problem.message} data-testid="redirect-error" /> : null}
      {!redirects ? <Skeleton className="h-row w-full" /> : null}
      {redirects && redirects.length > 0 ? (
        <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="redirect-list">
          {redirects.map((r) => (
            <li key={r.from} className="flex items-center gap-2 px-3 py-2" data-testid="redirect-row">
              <Mono className="min-w-0 flex-1 truncate text-mono-meta">
                {r.from} → {r.to}
              </Mono>
              <Badge>{r.permanent ? t('sites.redirects.permanentBadge') : t('sites.redirects.temporaryBadge')}</Badge>
              <Button size="icon-sm" variant="ghost" aria-label={t('sites.redirects.remove', { from: r.from })} onClick={() => void act({ tool: 'sites.redirects.set', input: { projectId: project.id, from: r.from, remove: true }, done: () => t('sites.redirects.removed'), refresh: [...PROJECT_READS, 'sites.redirects.list'] })}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}

export function SeoPart({ project }: { project: Project }) {
  const { t } = useApp();
  const read = useToolQuery('sites.seo.files.get', { projectId: project.id });
  if (read.error) return <ReadNotice title={t('sites.list.readError')} error={read.error} />;
  if (!read.data) return <Skeleton className="h-row w-full" />;
  return <SeoFiles key={project.id} project={project} robots={read.data.robots} llms={read.data.llms} sitemapUrl={read.data.sitemapUrl} />;
}

function SeoFiles({ project, robots: savedRobots, llms: savedLlms, sitemapUrl }: { project: Project; robots: string; llms: string; sitemapUrl: string | null }) {
  const { t } = useApp();
  const act = useAct();
  const [robots, setRobots] = useState(savedRobots);
  const [llms, setLlms] = useState(savedLlms);
  const [error, setError] = useState<ToolCallError | null>(null);
  const dirty = robots !== savedRobots || llms !== savedLlms;
  const save = () =>
    void act({
      tool: 'sites.seo.files.update',
      input: { projectId: project.id, ...(robots !== savedRobots ? { robots } : {}), ...(llms !== savedLlms ? { llms } : {}) },
      done: () => t('sites.seo.saved'),
      refresh: [...PROJECT_READS, 'sites.seo.files.get'],
      onError: onErrorInto(setError),
    });
  return (
    <section className="flex max-w-3xl flex-col gap-4" data-testid="part-seo-view">
      <PartHeader title={t('sites.seo.title')} />
      {sitemapUrl ? (
        <p className="text-body text-text-secondary">
          {t('sites.seo.sitemap')}{' '}
          <a href={sitemapUrl} target="_blank" rel="noopener noreferrer" className="hover:underline">
            <Mono className="text-mono-meta">{sitemapUrl}</Mono>
          </a>
        </p>
      ) : null}
      {error && !error.fieldMessage('robots') && !error.fieldMessage('llms') ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
      <Card title={t('sites.seo.robots')}>
        <div className="flex flex-col gap-1 p-3">
          <Textarea aria-label={t('sites.seo.robots')} rows={6} className="font-mono" value={robots} onChange={(e) => setRobots(e.target.value)} data-testid="seo-robots" />
          {error?.fieldMessage('robots') ? <p className="text-caption text-danger">{error.fieldMessage('robots')}</p> : null}
        </div>
      </Card>
      <Card title={t('sites.seo.llms')}>
        <div className="flex flex-col gap-1 p-3">
          <Textarea aria-label={t('sites.seo.llms')} rows={8} className="font-mono" value={llms} onChange={(e) => setLlms(e.target.value)} />
          {error?.fieldMessage('llms') ? <p className="text-caption text-danger">{error.fieldMessage('llms')}</p> : null}
        </div>
      </Card>
      <div className="flex justify-end">
        <Button variant="primary" disabled={!dirty} onClick={save} data-testid="seo-save">
          {t('records.save')}
        </Button>
      </div>
    </section>
  );
}

type Domain = ToolOutput<'sites.domains.list'>['domains'][number];

export function DomainPart({ project }: { project: Project }) {
  const { t } = useApp();
  const act = useAct();
  const list = useToolQuery('sites.domains.list', { projectId: project.id });
  const [host, setHost] = useState('');
  const [flatten, setFlatten] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const refresh = ['sites.domains.list', ...PROJECT_READS];
  const elsewhere = error?.body.reason === 'domain-on-another-site';
  const everywhere = useToolQuery('sites.domains.list', error?.body.reason === 'domain-on-deleted-site' ? {} : null);
  const held = everywhere.data?.domains.find((d) => error?.message.startsWith(`${d.host} `));
  const add = async (move = false) => {
    const made = await act({ tool: 'sites.domains.add', input: { projectId: project.id, host: host.trim(), ...(flatten ? { flatten } : {}), ...(move ? { move } : {}) }, done: (d) => t(d.status === 'verified' ? 'sites.domain.verified' : 'sites.domain.added', { host: d.host }), refresh, onError: onErrorInto(setError) });
    if (made) {
      setHost('');
      setError(null);
    }
  };
  const tone = (status: Domain['status']) => (status === 'verified' ? 'success' : status === 'pending' ? 'warning' : 'danger');
  return (
    <section className="flex max-w-3xl flex-col gap-4" data-testid="part-domain-view">
      <PartHeader title={t('sites.domain.title')} />
      <form
        className="flex flex-col gap-2 rounded-md border border-border p-3 sm:flex-row sm:items-end"
        onSubmit={(e) => {
          e.preventDefault();
          if (host.trim()) void add();
        }}
      >
        <Input className="font-mono sm:flex-1" aria-label={t('sites.domain.host')} value={host} onChange={(e) => setHost(e.target.value)} placeholder={t('sites.domain.hostHint')} data-testid="domain-host" />
        <label className="flex items-center gap-2 pb-2 text-small text-text-secondary">
          <Switch checked={flatten} onCheckedChange={setFlatten} />
          {t('sites.domain.flatten')}
        </label>
        <Button type="submit" disabled={!host.trim()} data-testid="domain-add">
          {t('sites.domain.connect')}
        </Button>
      </form>
      {error ? (
        <Notice
          tone="danger"
          title={t('sites.domain.notConnected')}
          description={error.message}
          action={
            elsewhere ? (
              <Button size="sm" onClick={() => void add(true)} data-testid="domain-move">
                {t('sites.domain.moveHere')}
              </Button>
            ) : held ? (
              <Button size="sm" onClick={() => void act({ tool: 'sites.domains.remove', input: { id: held.id }, done: () => t('sites.domain.removed', { host: held.host }), refresh, onError: onErrorInto(setError) }).then((freed) => (freed ? add() : undefined))} data-testid="domain-free">
                {t('sites.domain.free', { host: held.host })}
              </Button>
            ) : null
          }
          data-testid="domain-error"
        />
      ) : null}
      {list.error ? <ReadNotice title={t('sites.list.readError')} error={list.error} /> : null}
      {(list.data?.domains ?? []).map((d) => (
        <Card
          key={d.id}
          title={<Mono className="text-mono-meta">{d.host}</Mono>}
          actions={<Badge tone={tone(d.status)}>{t(`sites.domain.status.${d.status}` as MessageKey)}</Badge>}
          data-testid="domain-card"
        >
          <div className="flex flex-col gap-3 p-3">
            {d.notice ? <p className="text-body text-text-secondary">{d.notice}</p> : null}
            {d.status === 'pending' ? (
              <>
                <p className="text-body text-text-muted">{t('sites.domain.addRecords')}</p>
                <ul className="flex flex-col divide-y divide-border rounded-md border border-border" aria-label={t('sites.domain.records')}>
                  {d.records.map((r) => (
                    <li key={`${r.type} ${r.host}`} className="flex flex-col gap-1 p-2" data-testid="domain-record">
                      <Badge className="self-start">{r.type}</Badge>
                      <span className="flex items-start gap-2">
                        <span className="w-14 shrink-0 text-small text-text-muted">{t('sites.domain.recordHost')}</span>
                        <Mono className="min-w-0 flex-1 break-all text-mono-meta">{r.host}</Mono>
                        <CopyButton text={r.host} />
                      </span>
                      <span className="flex items-start gap-2">
                        <span className="w-14 shrink-0 text-small text-text-muted">{t('sites.domain.recordValue')}</span>
                        <Mono className="min-w-0 flex-1 break-all text-mono-meta">{r.value}</Mono>
                        <CopyButton text={r.value} />
                      </span>
                    </li>
                  ))}
                </ul>
              </>
            ) : null}
            {d.status === 'verified' && d.certificate === 'pending' ? <p className="text-body text-text-muted">{t('sites.domain.certificatePending')}</p> : null}
            <div className="flex flex-wrap justify-end gap-2">
              {d.status === 'pending' || (d.status === 'verified' && d.certificate === 'pending') ? (
                <Button
                  variant="primary"
                  onClick={() =>
                    void act({
                      tool: 'sites.domains.verify',
                      input: { id: d.id },
                      done: (out: Domain) => (out.status !== 'verified' ? t('sites.domain.stillPending') : out.certificate === 'issued' ? t('sites.domain.verified', { host: d.host }) : t('sites.domain.certificatePending')),
                      refresh,
                    })
                  }
                  data-testid="domain-verify"
                >
                  {d.status === 'pending' ? t('sites.domain.verify') : t('sites.domain.checkCertificate')}
                </Button>
              ) : null}
              <Button variant="danger" onClick={() => void act({ tool: 'sites.domains.remove', input: { id: d.id }, done: () => t('sites.domain.removed', { host: d.host }), refresh })} data-testid="domain-remove">
                {t('sites.domain.remove')}
              </Button>
            </div>
          </div>
        </Card>
      ))}
    </section>
  );
}

export function CopyButton({ text }: { text: string }) {
  const { t } = useApp();
  const toast = useToast();
  return (
    <Button
      size="icon-sm"
      variant="ghost"
      aria-label={t('sites.form.copy')}
      onClick={() =>
        void navigator.clipboard.writeText(text).then(
          () => toast({ message: t('sites.form.copied') }),
          () => toast({ message: t('sites.form.copyFailed'), tone: 'danger' }),
        )
      }
    >
      <Icon icon={Copy} size="sm" />
    </Button>
  );
}

const PERIODS = [7, 30, 90] as const;
const BREAKDOWNS = ['source', 'page', 'device', 'country', 'browser', 'campaign', 'day'] as const;
type Breakdown = (typeof BREAKDOWNS)[number];

export function AnalyticsPart({ project }: { project: Project }) {
  const { t, format } = useApp();
  const [days, setDays] = useState<(typeof PERIODS)[number]>(30);
  const [by, setBy] = useState<Breakdown>('source');
  const [range] = useState(() => {
    const to = new Date();
    to.setUTCHours(23, 59, 59, 0);
    return to.getTime();
  });
  const input = { projectId: project.id, from: new Date(range - days * 86_400_000).toISOString(), to: new Date(range).toISOString(), by: [by] };
  const figures = useToolQuery('sites.analytics.query', input);
  const pageName = (id: string | null) => project.pages.find((p) => p.id === id)?.name ?? id ?? '—';
  const stat = (key: string, label: MessageKey, value: (n: number) => string = (n) => format.number(n)) => <Stat key={key} label={t(label)} value={figures.data ? value(figures.data.totals[key] ?? 0) : '—'} loading={!figures.data && !figures.error} />;
  return (
    <section className="flex flex-col gap-4" data-testid="part-analytics-view">
      <div className="flex flex-wrap items-end justify-between gap-2">
        <PartHeader title={t('sites.analytics.title')} />
        <div className="flex gap-2">
          <Select value={String(days)} onValueChange={(value) => setDays(Number(value) as (typeof PERIODS)[number])}>
            <SelectTrigger className="w-36" aria-label={t('sites.analytics.period')} data-testid="analytics-period">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {PERIODS.map((d) => (
                <SelectItem key={d} value={String(d)}>
                  {t('sites.analytics.lastDays', { days: d })}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Select value={by} onValueChange={(value) => setBy(value as Breakdown)}>
            <SelectTrigger className="w-36" aria-label={t('sites.analytics.by')} data-testid="analytics-by">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {BREAKDOWNS.map((b) => (
                <SelectItem key={b} value={b}>
                  {t(`sites.analytics.by.${b}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      </div>
      {figures.error ? <ReadNotice title={t('sites.list.readError')} error={figures.error} /> : null}
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-5">
        {stat('visits', 'sites.analytics.visits')}
        {stat('views', 'sites.analytics.views')}
        {stat('uniqueVisitors', 'sites.analytics.unique')}
        {stat('conversions', 'sites.analytics.conversions')}
        {stat('avgSecondsOnPage', 'sites.analytics.time', (n) => t('sites.analytics.seconds', { seconds: format.number(Math.round(n)) }))}
      </div>
      {figures.data && figures.data.rows.length > 0 ? (
        <div className="overflow-x-auto">
          <Table aria-label={t('sites.analytics.title')}>
            <TableHeader>
              <tr>
                <TableHead>{t(`sites.analytics.by.${by}` as MessageKey)}</TableHead>
                <TableHead className="text-end">{t('sites.analytics.visits')}</TableHead>
                <TableHead className="hidden text-end sm:table-cell">{t('sites.analytics.views')}</TableHead>
                <TableHead className="text-end">{t('sites.analytics.conversions')}</TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {figures.data.rows.map((r) => {
                const key = r.key[by] ?? null;
                return (
                  <TableRow key={key ?? 'none'} data-testid="analytics-row">
                    <TableCell className="max-w-0">
                      <span className="block truncate">{by === 'page' ? pageName(key) : (key ?? t('sites.analytics.unknown'))}</span>
                    </TableCell>
                    <TableCell className="text-end">
                      <Mono>{format.number(r.values['visits'] ?? 0)}</Mono>
                    </TableCell>
                    <TableCell className="hidden text-end sm:table-cell">
                      <Mono>{format.number(r.values['views'] ?? 0)}</Mono>
                    </TableCell>
                    <TableCell className="text-end">
                      <Mono>{format.number(r.values['conversions'] ?? 0)}</Mono>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </div>
      ) : null}
    </section>
  );
}

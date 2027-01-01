// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { ExternalLink, Monitor, MousePointerClick, Smartphone, Sparkles } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { PictureInput } from '../../money/picture-input.tsx';
import { useOpenAssistant } from '../../shell/assistant-panel.tsx';
import { typeKey } from '../common.tsx';
import { DesignGallery, type DesignStarter } from '../design-gallery.tsx';
import { FORM_READS } from './common.ts';
import type { Form, FormDesign } from './types.ts';

const AUTO = 'auto';

const FONTS: readonly { key: MessageKey; stack: string }[] = [
  { key: 'sites.design.font.sans', stack: 'ui-sans-serif, system-ui, -apple-system, Segoe UI, Roboto, sans-serif' },
  { key: 'sites.design.font.classicSans', stack: 'Helvetica Neue, Helvetica, Arial, sans-serif' },
  { key: 'sites.design.font.serif', stack: 'Georgia, Times New Roman, serif' },
  { key: 'sites.design.font.elegant', stack: 'ui-serif, New York, Charter, Georgia, serif' },
  { key: 'sites.design.font.rounded', stack: 'ui-rounded, SF Pro Rounded, Nunito, system-ui, sans-serif' },
  { key: 'sites.design.font.mono', stack: 'ui-monospace, SF Mono, Menlo, monospace' },
];

const CORNERS: readonly { key: MessageKey; field: string; button: string }[] = [
  { key: 'sites.design.cornersSquare', field: '2px', button: '2px' },
  { key: 'sites.design.cornersSoft', field: '10px', button: '10px' },
  { key: 'sites.design.cornersRound', field: '16px', button: '16px' },
  { key: 'sites.design.cornersPill', field: '14px', button: '999px' },
];

const COLOURS: readonly { token: string; key: MessageKey }[] = [
  { token: 'colour.primary', key: 'sites.design.primary' },
  { token: 'colour.background', key: 'sites.design.surface' },
  { token: 'page.background', key: 'sites.design.page' },
  { token: 'colour.text', key: 'sites.design.text' },
  { token: 'colour.button-text', key: 'sites.design.buttonText' },
];

const HEX = /^#[0-9a-f]{6}$/i;

export function DesignEditor({ form }: { form: Form }) {
  const { t } = useApp();
  const act = useAct();
  const start = form.design ?? {};
  const [layout, setLayout] = useState<string>(start.layout ?? AUTO);
  const [showTitle, setShowTitle] = useState(start.title !== null);
  const [title, setTitle] = useState(start.title ?? '');
  const [intro, setIntro] = useState(start.intro ?? '');
  const [logo, setLogo] = useState(start.logo ?? '');
  const [cover, setCover] = useState(start.cover ?? '');
  const [background, setBackground] = useState(start.background ?? '');
  const [width, setWidth] = useState(start.width ? String(start.width) : '');
  const [card, setCard] = useState(start.card !== false);
  const [columns, setColumns] = useState<string>(start.columns === 2 ? '2' : '1');
  const [inputStyle, setInputStyle] = useState<string>(start.inputStyle ?? 'box');
  const [labels, setLabels] = useState<string>(start.labels ?? 'top');
  const [spacing, setSpacing] = useState(start.spacing !== undefined ? String(start.spacing) : '');
  const [tokens, setTokens] = useState<Record<string, string>>(start.tokens ?? {});
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);

  const token = (name: string, value: string) => setTokens((now) => {
    const next = { ...now };
    if (value.trim() === '') delete next[name];
    else next[name] = value.trim();
    return next;
  });
  const corner = CORNERS.find((c) => tokens['field.radius'] === c.field && tokens['button.radius'] === c.button)?.key ?? AUTO;

  const design: FormDesign = {
    ...(layout !== AUTO ? { layout: layout as NonNullable<FormDesign['layout']> } : {}),
    ...(!showTitle ? { title: null } : title.trim() ? { title: title.trim() } : {}),
    ...(intro.trim() ? { intro: intro.trim() } : {}),
    ...(logo.trim() ? { logo: logo.trim() } : {}),
    ...(cover.trim() ? { cover: cover.trim() } : {}),
    ...(background.trim() ? { background: background.trim() } : {}),
    ...(width.trim() && Number.isFinite(Number(width)) ? { width: Math.round(Number(width)) } : {}),
    ...(!card ? { card: false } : {}),
    ...(columns === '2' ? { columns: 2 as const } : {}),
    ...(inputStyle === 'line' ? { inputStyle: 'line' as const } : {}),
    ...(labels === 'left' || labels === 'hidden' ? { labels } : {}),
    ...(spacing.trim() && Number.isFinite(Number(spacing)) ? { spacing: Math.round(Number(spacing)) } : {}),
    ...(Object.keys(tokens).length > 0 ? { tokens } : {}),
    ...(start.fonts ? { fonts: start.fonts } : {}),
  };
  const empty = Object.keys(design).length === 0;
  const dirty = JSON.stringify(empty ? null : design) !== JSON.stringify(form.design && Object.keys(form.design).length > 0 ? form.design : null);
  const guard = useLeaveGuard(() => dirty, { place: (search) => search['view'] ?? 'fields' });

  const save = async (next: FormDesign | null) => {
    setBusy(true);
    setError(null);
    await act({
      tool: 'sites.forms.update',
      input: { id: form.id, design: next },
      done: () => t('sites.form.saved'),
      refresh: FORM_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
  };
  const fieldError = (key: string) => error?.fieldMessage(`design.${key}`) ?? null;
  const openAssistant = useOpenAssistant();
  const ask = (idea: MessageKey) => openAssistant?.({ prompt: t('sites.design.askIdea', { kind: t(typeKey(form.kind)).toLowerCase(), idea: t(idea).toLowerCase() }), about: [{ kind: form.kind, id: form.id, label: form.name }] });

  return (
    <section className="flex flex-col gap-4" data-testid="form-design" aria-labelledby="form-design-title">
      {guard.question}
      <h2 id="form-design-title" className="text-title-sm text-text">
        {t('sites.design.title')}
      </h2>
      {error ? <Notice tone="danger" title={t('sites.form.notSaved')} description={error.message} /> : null}
      <DesignGallery
        busy={busy}
        testId="form-design-gallery"
        onPick={(starter: DesignStarter) => {
          const keep = form.design ?? {};
          const next: FormDesign = { ...starter.design, ...(keep.title !== undefined ? { title: keep.title } : {}), ...(keep.intro ? { intro: keep.intro } : {}), ...(keep.logo ? { logo: keep.logo } : {}), ...(keep.cover ? { cover: keep.cover } : {}), ...(keep.background ? { background: keep.background } : {}) };
          setBusy(true);
          void act({ tool: 'sites.forms.update', input: { id: form.id, design: next, css: starter.css }, done: () => t('sites.gallery.applied', { name: starter.name }), refresh: FORM_READS }).finally(() => setBusy(false));
        }}
      />
      {openAssistant ? (
        <Card title={t('sites.design.askAi')}>
          <div className="flex flex-col gap-2 p-3">
            <div className="flex flex-wrap gap-1.5">
              {(['sites.design.idea.calm', 'sites.design.idea.site', 'sites.design.idea.bold'] as const).map((idea) => (
                <Button key={idea} size="sm" variant="secondary" onClick={() => ask(idea)} data-testid="design-ask-idea">
                  <Icon icon={Sparkles} size="sm" />
                  {t(idea)}
                </Button>
              ))}
            </div>
          </div>
        </Card>
      ) : null}
      <Card>
        <div className="flex flex-col gap-1 p-3">
          <FieldRow label={t('sites.design.layout')} htmlFor="design-layout">
            <Select value={layout} onValueChange={setLayout}>
              <SelectTrigger id="design-layout" data-testid="design-layout">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={AUTO}>{t('sites.design.layoutAuto')}</SelectItem>
                <SelectItem value="one-page">{t('sites.design.layoutOnePage')}</SelectItem>
                <SelectItem value="one-at-a-time">{t('sites.design.layoutSteps')}</SelectItem>
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('sites.design.showHeading')} htmlFor="design-show-title">
            <div className="flex min-h-control items-center">
              <Switch id="design-show-title" checked={showTitle} onCheckedChange={setShowTitle} />
            </div>
          </FieldRow>
          {showTitle ? (
            <FieldRow label={t('sites.design.heading')} htmlFor="design-title" error={fieldError('title')}>
              <Input id="design-title" value={title} maxLength={200} placeholder={form.name} onChange={(e) => setTitle(e.target.value)} data-testid="design-heading" />
            </FieldRow>
          ) : null}
          <FieldRow label={t('sites.design.intro')} htmlFor="design-intro" error={fieldError('intro')}>
            <Textarea id="design-intro" rows={2} value={intro} maxLength={2000} onChange={(e) => setIntro(e.target.value)} data-testid="design-intro" />
          </FieldRow>
        </div>
      </Card>
      <Card title={t('sites.design.colours')}>
        <div className="flex flex-col gap-1 p-3">
          {COLOURS.map((c) => (
            <FieldRow key={c.token} label={t(c.key)} htmlFor={`design-${c.token}`} error={fieldError(`tokens.${c.token}`)}>
              <div className="flex items-center gap-2">
                <input
                  type="color"
                  aria-label={t(c.key)}
                  className="size-control shrink-0 cursor-pointer rounded-md border border-border bg-surface p-0.5"
                  value={HEX.test(tokens[c.token] ?? '') ? (tokens[c.token] as string) : undefined}
                  onChange={(e) => token(c.token, e.target.value)}
                />
                <Input id={`design-${c.token}`} className="font-mono" value={tokens[c.token] ?? ''} placeholder={t('sites.design.fontDefault')} onChange={(e) => token(c.token, e.target.value)} />
              </div>
            </FieldRow>
          ))}
        </div>
      </Card>
      <Card title={t('sites.design.shape')}>
        <div className="flex flex-col gap-1 p-3">
          <FieldRow label={t('sites.design.corners')} htmlFor="design-corners">
            <Select
              value={corner}
              onValueChange={(value) => {
                const picked = CORNERS.find((c) => c.key === value);
                token('field.radius', picked?.field ?? '');
                token('button.radius', picked?.button ?? '');
              }}
            >
              <SelectTrigger id="design-corners">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={AUTO}>{t('sites.design.fontDefault')}</SelectItem>
                {CORNERS.map((c) => (
                  <SelectItem key={c.key} value={c.key}>
                    {t(c.key)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          {(['font.heading', 'font.body'] as const).map((name) => (
            <FieldRow key={name} label={t(name === 'font.heading' ? 'sites.design.headingFont' : 'sites.design.bodyFont')} htmlFor={`design-${name}`}>
              <Select value={FONTS.find((f) => f.stack === tokens[name])?.stack ?? AUTO} onValueChange={(value) => token(name, value === AUTO ? '' : value)}>
                <SelectTrigger id={`design-${name}`}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={AUTO}>{t('sites.design.fontDefault')}</SelectItem>
                  {FONTS.map((f) => (
                    <SelectItem key={f.key} value={f.stack}>
                      {t(f.key)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
          ))}
          <FieldRow label={t('sites.design.width')} htmlFor="design-width" error={fieldError('width')}>
            <Input id="design-width" type="number" min={320} max={1200} value={width} onChange={(e) => setWidth(e.target.value)} />
          </FieldRow>
          {(
            [
              ['columns', columns, setColumns, 'sites.design.columns', [['1', 'sites.design.columnsOne'], ['2', 'sites.design.columnsTwo']]],
              ['input-style', inputStyle, setInputStyle, 'sites.design.inputStyle', [['box', 'sites.design.inputBox'], ['line', 'sites.design.inputLine']]],
              ['labels', labels, setLabels, 'sites.design.labels', [['top', 'sites.design.labelsTop'], ['left', 'sites.design.labelsLeft'], ['hidden', 'sites.design.labelsHidden']]],
            ] as const
          ).map(([key, value, set, label, options]) => (
            <FieldRow key={key} label={t(label)} htmlFor={`design-${key}`}>
              <Select value={value} onValueChange={set}>
                <SelectTrigger id={`design-${key}`} data-testid={`design-${key}`}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {options.map(([v, k]) => (
                    <SelectItem key={v} value={v}>
                      {t(k)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
          ))}
          <FieldRow label={t('sites.design.spacing')} htmlFor="design-spacing" error={fieldError('spacing')}>
            <Input id="design-spacing" type="number" min={4} max={80} value={spacing} placeholder="22" onChange={(e) => setSpacing(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('sites.design.card')} htmlFor="design-card">
            <div className="flex min-h-control items-center">
              <Switch id="design-card" checked={card} onCheckedChange={setCard} />
            </div>
          </FieldRow>
        </div>
      </Card>
      <Card title={t('sites.design.pictures')}>
        <div className="flex flex-col gap-1 p-3">
          {(
            [
              ['logo', logo, setLogo, 'sites.design.logo'],
              ['cover', cover, setCover, 'sites.design.cover'],
              ['background', background, setBackground, 'sites.design.background'],
            ] as const
          ).map(([key, value, set, label]) => (
            <FieldRow key={key} label={t(label)} htmlFor={`design-${key}`} error={fieldError(key)}>
              <PictureInput id={`design-${key}`} value={value} onChange={set} testId={`design-${key}`} />
            </FieldRow>
          ))}
        </div>
      </Card>
      <div className="flex flex-wrap justify-end gap-2">
        {form.design ? (
          <Button variant="ghost" disabled={busy} onClick={() => void save(null)} data-testid="design-reset">
            {t('sites.design.reset')}
          </Button>
        ) : null}
        <Button variant="primary" disabled={!dirty || busy} onClick={() => void save(empty ? null : design)} data-testid="design-save">
          {t('records.save')}
        </Button>
      </div>
    </section>
  );
}

export function FormPreview({ form }: { form: Form }) {
  const { t } = useApp();
  const [phone, setPhone] = useState(false);
  const [picking, setPicking] = useState(false);
  const frame = useRef<HTMLIFrameElement>(null);
  const openAssistant = useOpenAssistant();
  const origin = new URL(form.previewUrl).origin;
  const tell = (on: boolean) => frame.current?.contentWindow?.postMessage({ type: 'ps-pick-mode', on }, origin);
  useEffect(() => {
    tell(picking);
    const heard = (event: MessageEvent<unknown>) => {
      if (event.origin !== origin || event.source !== frame.current?.contentWindow) return;
      const data = event.data as { type?: unknown; key?: unknown; label?: unknown };
      if (data.type !== 'ps-picked' || typeof data.key !== 'string') return;
      const label = typeof data.label === 'string' ? data.label.slice(0, 200) : '';
      const part = data.key === 'heading' ? t('sites.pick.heading') : data.key === 'intro' ? t('sites.pick.intro') : t('sites.pick.question', { label });
      setPicking(false);
      const key = /^[A-Za-z0-9_.-]{1,80}$/.test(data.key) ? data.key : undefined;
      openAssistant?.({ about: [{ kind: form.kind, id: form.id, ...(key ? { part: key } : {}), label: t('sites.pick.chip', { name: form.name, part }) }] });
    };
    window.addEventListener('message', heard);
    return () => window.removeEventListener('message', heard);
  }, [picking, origin, form.id, form.name, form.kind, openAssistant, t]);
  return (
    <section className="flex min-w-0 flex-col gap-2 xl:sticky xl:top-4 xl:self-start" aria-labelledby="form-preview-title" data-testid="form-preview">
      <div className="flex items-center justify-between gap-2">
        <h2 id="form-preview-title" className="text-title-sm text-text">
          {t('sites.preview.title')}
        </h2>
        <div className="flex items-center gap-1">
          <Button size="icon-sm" variant={phone ? 'ghost' : 'secondary'} aria-label={t('sites.preview.desktop')} aria-pressed={!phone} onClick={() => setPhone(false)}>
            <Icon icon={Monitor} size="sm" />
          </Button>
          <Button size="icon-sm" variant={phone ? 'secondary' : 'ghost'} aria-label={t('sites.preview.phone')} aria-pressed={phone} onClick={() => setPhone(true)}>
            <Icon icon={Smartphone} size="sm" />
          </Button>
          {openAssistant ? (
            <Button size="sm" variant={picking ? 'secondary' : 'ghost'} aria-pressed={picking} onClick={() => setPicking(!picking)} data-testid="form-preview-pick">
              <Icon icon={MousePointerClick} size="sm" />
              {t('sites.pick.button')}
            </Button>
          ) : null}
          <Button asChild size="icon-sm" variant="ghost">
            <a href={form.previewUrl} target="_blank" rel="noopener noreferrer" aria-label={t('sites.preview.open')} data-testid="form-preview-open">
              <Icon icon={ExternalLink} size="sm" />
            </a>
          </Button>
        </div>
      </div>
      <iframe
        key={`${form.version} ${form.previewUrl}`}
        ref={frame}
        onLoad={() => tell(picking)}
        title={t('sites.preview.title')}
        src={form.previewUrl}
        sandbox="allow-scripts allow-same-origin allow-popups"
        referrerPolicy="no-referrer"
        className={phone ? 'h-160 w-full max-w-sm self-center rounded-lg border border-border bg-surface' : 'h-160 w-full rounded-lg border border-border bg-surface'}
        data-testid="form-preview-frame"
      />
    </section>
  );
}

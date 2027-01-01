// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Input, Notice, Skeleton, cn } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { ArrowLeft, ExternalLink, Monitor, Pencil, Smartphone, Tablet } from 'lucide-react';
import { useEffect, useRef, useState, type RefObject } from 'react';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useBoot } from '../../api/boot.ts';
import type { ToolCallError } from '../../api/tools.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import { useAct } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { AgentTab, MessagingTab, StyleTab, WindowTab } from './builder-tabs.tsx';
import { CHAT_READS, draftOf, modeOf, type Design, type Draft, type Ui, type Widget } from './chat-parts.tsx';
import { GetCodeDialog, WordPressDialog } from './install.tsx';

const PREVIEW = 'mados-chat-preview';
const HEX = /^#[0-9a-f]{6}$/i;
const TABS = ['style', 'window', 'messaging', 'agent'] as const;
type Tab = (typeof TABS)[number];
type Device = 'desktop' | 'tablet' | 'mobile';

export function ChatWidgetScreen() {
  const { subAccountId, widgetId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !widgetId) return <ModulePage module="sites" />;
  return <WidgetLoader key={`${subAccountId} ${widgetId}`} subAccountId={subAccountId} widgetId={widgetId} />;
}

function WidgetLoader({ subAccountId, widgetId }: { subAccountId: string; widgetId: string }) {
  const { t } = useApp();
  const read = useToolQuery('sites.chat-widgets.get', { id: widgetId });
  if (read.error && !read.data)
    return (
      <div className="flex flex-col gap-4 p-6">
        <BackLink subAccountId={subAccountId} />
        <Notice tone="danger" title={read.error.code === 'not_found' ? t('sites.widgets.notFound') : t('sites.list.readError')} description={read.error.message} />
      </div>
    );
  if (!read.data)
    return (
      <div className="flex flex-col gap-3 p-6" aria-busy="true">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-row w-full" />
      </div>
    );
  return <Builder widget={read.data} subAccountId={subAccountId} />;
}

function BackLink({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  return (
    <Link to="/s/$subAccountId/sites/chat-widgets" params={{ subAccountId }} className="flex items-center gap-1.5 text-body-medium text-text-secondary hover:text-text" data-testid="widget-back">
      <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
      {t('sites.chat.back')}
    </Link>
  );
}

function Builder({ widget, subAccountId }: { widget: Widget; subAccountId: string }) {
  const { t } = useApp();
  const act = useAct();
  const [saved, setSaved] = useState(() => draftOf(widget));
  const [draft, setDraft] = useState(saved);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [tab, setTab] = useState<Tab>('style');
  const [device, setDevice] = useState<Device>('desktop');
  const [everSaved, setEverSaved] = useState(widget.updatedAt !== widget.createdAt);
  const [coding, setCoding] = useState(false);
  const [wordpress, setWordpress] = useState(false);
  const [version, setVersion] = useState(0);
  const dirty = JSON.stringify(draft) !== JSON.stringify(saved);
  const guard = useLeaveGuard(() => dirty);
  const set = (patch: Partial<Draft>) => setDraft((d) => ({ ...d, ...patch }));
  const setDesign = (patch: Partial<Design>) => setDraft((d) => ({ ...d, design: { ...d.design, ...patch } }));
  const problem = (key: string) => error?.fieldMessage(key) ?? null;
  const ui: Ui = { draft, set, setDesign, problem };

  const keep = (done: Partial<Widget>) => {
    const next = draftOf({ ...widget, ...done });
    setSaved(next);
    setDraft(next);
    setError(null);
    setEverSaved(true);
  };

  const save = async () => {
    setBusy(true);
    const mode = modeOf(draft);
    const input: ToolInput<'sites.chat-widgets.update'> = {
      id: widget.id,
      name: draft.name.trim() || saved.name,
      greeting: draft.greeting,
      color: draft.color.trim() || null,
      awayMessage: draft.awayMessage.trim() || null,
      allowedHosts: draft.allowedHosts
        .split(/[,\s]+/)
        .map((h) => h.trim())
        .filter(Boolean),
      preChat: draft.preChat,
      projectIds: draft.projectIds,
      ...(JSON.stringify(draft.officeHours) !== JSON.stringify(saved.officeHours) ? { officeHours: draft.officeHours } : {}),
      ...(draft.agentId !== saved.agentId || mode !== modeOf(saved) ? { agentId: draft.agentId, agentMode: mode } : {}),
      aiNotice: mode !== 'off' && draft.aiNotice.trim() !== '' ? draft.aiNotice.trim() : null,
      spam: draft.spam,
      spamAction: draft.spamAction,
      ...(JSON.stringify(draft.channels) !== JSON.stringify(saved.channels) ? { channels: draft.channels } : {}),
      design: draft.design,
    };
    const done = await act({
      tool: 'sites.chat-widgets.update',
      input,
      done: () => t('sites.widgets.saved'),
      refresh: [...CHAT_READS, 'live-ai-agents.get', 'live-ai-agents.list'],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (done) {
      keep(done);
      setVersion((v) => v + 1);
    }
  };

  const rename = async (name: string) => {
    const next = name.trim();
    if (next === '' || next === saved.name) return;
    const done = await act({ tool: 'sites.chat-widgets.update', input: { id: widget.id, name: next }, done: () => t('sites.chat.renamed'), refresh: CHAT_READS });
    if (done) {
      setSaved((s) => ({ ...s, name: done.name }));
      setDraft((d) => ({ ...d, name: done.name }));
      setEverSaved(true);
    }
  };

  const current: Widget = { ...widget, design: draft.design };
  return (
    <div className="flex h-dvh min-h-0 flex-col overflow-hidden bg-surface" data-testid="widget-page" data-widget-id={widget.id}>
      {guard.question}
      <div className="flex min-h-16 shrink-0 flex-wrap items-center gap-3 border-b border-border px-4 py-2">
        <div className="flex items-center gap-3">
          <BackLink subAccountId={subAccountId} />
          <span className="h-6 border-s border-border" aria-hidden="true" />
        </div>
        <NameEditor name={saved.name} onRename={(name) => void rename(name)} />
        <div className="ms-auto flex flex-col items-end gap-1">
          <div className="flex items-center gap-2">
            <Button variant="secondary" onClick={() => setWordpress(true)} data-testid="widget-wordpress">
              {t('sites.chat.wordpress.button')}
            </Button>
            <Button
              variant="secondary"
              disabled={dirty || widget.allowedHosts.length > 0}
              title={widget.allowedHosts.length > 0 ? t('sites.chat.testPage.limited') : undefined}
              onClick={() => window.open(`${new URL(widget.previewUrl).origin}/_ps/chat-test?key=${encodeURIComponent(widget.widgetKey)}`, '_blank', 'noopener')}
              data-testid="chat-test-page"
            >
              <Icon icon={ExternalLink} size="sm" />
              {t('sites.chat.testPage')}
            </Button>
            <Button variant="secondary" disabled={!everSaved || dirty} onClick={() => setCoding(true)} data-testid="widget-get-code">
              {t('sites.chat.getCode')}
            </Button>
            <span className="relative">
              <Button variant="primary" disabled={!dirty || busy} onClick={() => void save()} data-testid="widget-save">
                {t('sites.chat.save')}
              </Button>
              {dirty ? <span className="absolute -end-0.5 -top-0.5 size-2 rounded-full bg-warning" aria-label={t('sites.chat.unsaved')} data-testid="widget-unsaved" /> : null}
            </span>
          </div>
          {error ? (
            <p role="alert" className="max-w-90 text-end text-small text-danger" data-testid="widget-refused">
              {error.message}
            </p>
          ) : null}
        </div>
      </div>
      <div className="flex min-h-0 flex-1 flex-col md:flex-row">
        <aside className="flex min-h-0 w-full shrink-0 flex-col border-e border-border md:w-90">
          <div role="tablist" aria-label={t('sites.chat.title')} className="flex shrink-0 items-end gap-5 overflow-x-auto border-b border-border px-3">
            {TABS.map((name) => (
              <button
                key={name}
                type="button"
                role="tab"
                aria-selected={tab === name}
                onClick={() => setTab(name)}
                className={cn('-mb-px whitespace-nowrap border-b-2 py-2.5 text-body-medium', tab === name ? 'border-accent text-accent' : 'border-transparent text-text hover:text-text-secondary')}
                data-testid={`widget-tab-${name}`}
              >
                {t(`sites.chat.tab.${name}`)}
              </button>
            ))}
          </div>
          <div className="min-h-0 flex-1 overflow-y-auto px-3 pt-3 pb-10" role="tabpanel">
            {tab === 'style' ? <StyleTab key={version} ui={ui} widget={widget} /> : null}
            {tab === 'window' ? <WindowTab key={version} ui={ui} /> : null}
            {tab === 'messaging' ? <MessagingTab ui={ui} /> : null}
            {tab === 'agent' ? <AgentTab ui={ui} /> : null}
          </div>
        </aside>
        <Preview widget={widget} draft={draft} tab={tab} device={device} onDevice={setDevice} />
      </div>
      {coding ? <GetCodeDialog widget={current} open onClose={() => setCoding(false)} /> : null}
      {wordpress ? <WordPressDialog widget={current} open onClose={() => setWordpress(false)} /> : null}
    </div>
  );
}

function NameEditor({ name, onRename }: { name: string; onRename: (name: string) => void }) {
  const { t } = useApp();
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState(name);
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (editing) field.current?.select();
  }, [editing]);
  const finish = () => {
    setEditing(false);
    onRename(text);
  };
  return (
    <div className="flex min-w-0 flex-1 items-center justify-center gap-1.5">
      {editing ? (
        <Input
          ref={field}
          value={text}
          maxLength={120}
          aria-label={t('sites.create.name')}
          className="max-w-80 text-center text-title-sm"
          onChange={(e) => setText(e.target.value)}
          onBlur={finish}
          onKeyDown={(e) => {
            if (e.key === 'Enter') finish();
            if (e.key === 'Escape') {
              setText(name);
              setEditing(false);
            }
          }}
          data-testid="widget-name"
        />
      ) : (
        <>
          <h1 className="truncate text-title-sm text-text" data-testid="widget-title">
            {name}
          </h1>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label={t('sites.chat.rename')}
            onClick={() => {
              setText(name);
              setEditing(true);
            }}
            data-testid="widget-rename"
          >
            <Icon icon={Pencil} size="sm" />
          </Button>
        </>
      )}
    </div>
  );
}

function Preview({ widget, draft, tab, device, onDevice }: { widget: Widget; draft: Draft; tab: Tab; device: Device; onDevice: (device: Device) => void }) {
  const { t } = useApp();
  const frame = useRef<HTMLIFrameElement>(null);
  const [ready, setReady] = useState(0);
  const theme = useBoot().data?.theme;
  const origin = new URL(widget.previewUrl).origin;
  const mode = modeOf(draft);
  const hasForm = draft.design.contactForm && draft.preChat.length > 0;
  const formKey = JSON.stringify([draft.preChat, draft.design.contactForm, draft.design.optionalFields, draft.design.startLabel, draft.design.formIntro]);
  const [step, setStep] = useState<{ key: string; form: boolean }>({ key: formKey, form: false });
  if (step.key !== formKey) setStep({ key: formKey, form: true });
  const showForm = tab === 'window' && hasForm && step.form;
  const view = tab === 'style' ? 'closed' : tab === 'messaging' ? 'ended' : showForm ? 'form' : 'chat';
  const brandName = theme?.ok ? theme.data.name : '';
  const api = useOptionalApi();
  const business = api?.session.subAccounts.find((s) => s.id === api.subAccountId)?.name ?? '';
  const replier = api?.session.userName.trim().split(/\s+/)[0] ?? '';

  useEffect(() => {
    const heard = (event: MessageEvent) => {
      if (event.source === frame.current?.contentWindow && (event.data as { type?: unknown } | null)?.type === `${PREVIEW}-ready`) setReady((n) => n + 1);
    };
    window.addEventListener('message', heard);
    return () => window.removeEventListener('message', heard);
  }, []);

  useEffect(() => {
    if (ready === 0) return;
    frame.current?.contentWindow?.postMessage(
      {
        type: PREVIEW,
        view,
        device,
        widget: {
          color: HEX.test(draft.color) ? draft.color : null,
          greeting: draft.greeting,
          preChat: draft.preChat,
          aiNotice: mode === 'off' ? null : draft.aiNotice.trim() || null,
          aiAnswering: mode !== 'off',
          away: false,
          design: draft.design,
        },
        chat: { type: widget.type, links: widget.links, brand: brandName, business },
        messages: [
          { body: t('sites.widgets.preview.visitor'), from: 'visitor' },
          { body: t('sites.widgets.preview.reply'), from: mode === 'off' ? 'staff' : 'ai', name: replier || null },
        ],
      },
      origin,
    );
  }, [ready, draft, view, device, mode, origin, t, widget.type, widget.links, brandName, business, replier]);

  const devices = [
    { value: 'desktop', icon: Monitor },
    { value: 'tablet', icon: Tablet },
    { value: 'mobile', icon: Smartphone },
  ] as const;
  return (
    <section className="@container flex min-h-120 min-w-0 flex-1 flex-col bg-surface" aria-label={t('sites.widgets.preview')} data-testid="widget-preview">
      <div className="flex shrink-0 flex-col border-b border-border px-3 @2xl:flex-row @2xl:items-center @2xl:justify-center">
        {view !== 'closed' ? (
          <span className="flex items-center gap-2 whitespace-nowrap pt-2 @2xl:flex-1 @2xl:pt-0">
            <Badge tone="warning" data-testid="chat-preview-sample">
              {t('sites.widgets.preview.sample')}
            </Badge>
            {tab === 'window' && hasForm ? (
              <button type="button" className="text-small text-text-accent hover:underline" onClick={() => setStep({ key: formKey, form: !showForm })} data-testid="preview-step">
                {t(showForm ? 'sites.widgets.preview.showChat' : 'sites.widgets.preview.showForm')}
              </button>
            ) : null}
          </span>
        ) : null}
        <div role="radiogroup" aria-label={t('sites.widgets.preview')} className="flex items-end justify-center gap-5">
          {devices.map((d) => (
            <button
              key={d.value}
              type="button"
              role="radio"
              aria-checked={device === d.value}
              aria-label={t(`sites.chat.device.${d.value}`)}
              title={t(`sites.chat.device.${d.value}`)}
              onClick={() => onDevice(d.value)}
              className={cn('-mb-px border-b-2 px-1 py-2', device === d.value ? 'border-accent text-accent' : 'border-transparent text-text-secondary hover:text-text')}
              data-testid={`preview-${d.value}`}
            >
              <Icon icon={d.icon} size="md" />
            </button>
          ))}
        </div>
        {view !== 'closed' ? <span className="hidden @2xl:block @2xl:flex-1" /> : null}
      </div>
      <div className="flex min-h-0 flex-1 items-center justify-center overflow-auto p-4">
        {device === 'mobile' ? (
          <div className="relative flex h-180 w-96 shrink-0 flex-col overflow-hidden rounded-xl border-8 border-text bg-surface shadow-card">
            <span className="absolute start-1/2 top-0 z-10 h-5 w-28 -translate-x-1/2 rounded-b-xl bg-text rtl:translate-x-1/2" aria-hidden="true" />
            <PreviewFrame key="mobile" frame={frame} src={widget.previewUrl} className="h-full w-full" />
          </div>
        ) : device === 'tablet' ? (
          <div className="flex h-full max-h-256 w-192 max-w-full shrink-0 overflow-hidden rounded-xl border-8 border-text bg-surface">
            <PreviewFrame key="tablet" frame={frame} src={widget.previewUrl} className="h-full w-full" />
          </div>
        ) : (
          <PreviewFrame key="desktop" frame={frame} src={widget.previewUrl} className="h-full min-h-120 w-full self-stretch" />
        )}
      </div>
    </section>
  );
}

function PreviewFrame({ frame, src, className }: { frame: RefObject<HTMLIFrameElement | null>; src: string; className: string }) {
  const { t } = useApp();
  return <iframe ref={frame} src={src} title={t('sites.widgets.preview')} className={cn('block border-0 bg-surface', className)} data-testid="preview-frame" />;
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import { useRouterState } from '@tanstack/react-router';
import { ExternalLink } from 'lucide-react';
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { recordInPath } from '../shared/record-path.ts';
import { isProtectedPath } from '../shell/brand-css.tsx';
import { FRAME_SANDBOX } from './bootstrap.ts';

interface Version {
  version: number;
  status: 'draft' | 'waiting-approval' | 'running' | 'replaced' | 'rolled-back';
  hosts: string[];
  scopes: string[];
  slots: { slot: string; label: string }[];
}
interface Script {
  id: string;
  name: string;
  running: number | null;
  versions: Version[];
  runsHere: boolean;
}
interface Source {
  version: number;
  source: string;
  hosts: string[];
  slots: { slot: string; label: string }[];
  frame: string;
}

export interface SlotItem {
  scriptId: string;
  id: string;
  slot: 'menu-link' | 'button' | 'banner';
  label: string;
  url: string | null;
}

interface Pending {
  scriptName: string;
  tool: string;
  summary: string;
  count: number;
  resolve: (create: boolean) => void;
}

const SLOTS = ['menu-link', 'button', 'banner'] as const;
const HEARTBEAT_MS = 1_000;
const HUNG_MS = 4_000;
const PREVIEW_KEY = 'madops.scripts.preview';

export function previewedDrafts(): Record<string, number> {
  try {
    const value: unknown = JSON.parse(window.sessionStorage.getItem(PREVIEW_KEY) ?? '{}');
    return typeof value === 'object' && value !== null ? (value as Record<string, number>) : {};
  } catch {
    return {};
  }
}

export function previewDraft(scriptId: string, version: number | null): void {
  const next = { ...previewedDrafts() };
  if (version === null) delete next[scriptId];
  else next[scriptId] = version;
  try {
    window.sessionStorage.setItem(PREVIEW_KEY, JSON.stringify(next));
  } catch {
  }
  window.dispatchEvent(new Event('mados-scripts-preview'));
}

interface Slots {
  items: SlotItem[];
  click: (item: SlotItem) => void;
}

const SlotsContext = createContext<Slots>({ items: [], click: () => undefined });

export function useScriptSlots(slot: SlotItem['slot']): { items: SlotItem[]; click: (item: SlotItem) => void } {
  const { items, click } = useContext(SlotsContext);
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  return { items: isProtectedPath(pathname) ? [] : items.filter((i) => i.slot === slot), click };
}

export function ScriptsProvider({ children }: { children: ReactNode }) {
  const scripts = useToolQuery('scripts.list', {});
  const [previews, setPreviews] = useState(previewedDrafts);
  const [items, setItems] = useState<SlotItem[]>([]);
  const [pending, setPending] = useState<Pending | null>(null);
  const clicks = useRef(new Map<string, (itemId: string) => void>());
  const refresh = scripts.refresh;

  useEffect(() => {
    const timer = setInterval(() => void refresh(), 60_000);
    return () => clearInterval(timer);
  }, [refresh]);
  useEffect(() => {
    const changed = () => setPreviews(previewedDrafts());
    window.addEventListener('mados-scripts-preview', changed);
    return () => window.removeEventListener('mados-scripts-preview', changed);
  }, []);

  const running = (scripts.data?.scripts ?? []).flatMap((s) => {
    const draft = previews[s.id];
    if (draft !== undefined && s.versions.some((v) => v.version === draft)) return [{ script: s, version: draft }];
    return s.runsHere && s.running !== null ? [{ script: s, version: s.running }] : [];
  });
  const runningKey = running.map((r) => `${r.script.id}@${r.version}`).join(',');

  useEffect(() => {
    const live = new Set(running.map((r) => r.script.id));
    setItems((all) => (all.every((i) => live.has(i.scriptId)) ? all : all.filter((i) => live.has(i.scriptId))));
  }, [runningKey]);

  const slots = useMemo<Slots>(() => ({ items, click: (item) => clicks.current.get(item.scriptId)?.(item.id) }), [items]);

  return (
    <SlotsContext.Provider value={slots}>
      {children}
      {running.map(({ script, version }) => (
        <ScriptFrame
          key={`${script.id}@${version}`}
          script={script}
          version={version}
          onItems={(change) => setItems((all) => change(all))}
          onClicks={(send) => {
            if (send) clicks.current.set(script.id, send);
            else clicks.current.delete(script.id);
          }}
          onAsk={(ask) => setPending(ask)}
        />
      ))}
      {pending ? <ScriptCard pending={pending} onDone={() => setPending(null)} /> : null}
    </SlotsContext.Provider>
  );
}

function ScriptFrame({
  script,
  version,
  onItems,
  onClicks,
  onAsk,
}: {
  script: Script;
  version: number;
  onItems: (change: (all: SlotItem[]) => SlotItem[]) => void;
  onClicks: (send: ((itemId: string) => void) | null) => void;
  onAsk: (pending: Pending) => void;
}) {
  const { t } = useApp();
  const api = useApi();
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const frame = useRef<HTMLIFrameElement>(null);
  const loads = useRef(0);
  const [source, setSource] = useState<Source | null>(null);
  const [hung, setHung] = useState(false);
  const [widget, setWidget] = useState(false);
  const latest = useRef({ onItems, onClicks, onAsk, name: script.name, declared: script.versions.find((v) => v.version === version) });
  latest.current = { onItems, onClicks, onAsk, name: script.name, declared: script.versions.find((v) => v.version === version) };

  useEffect(() => {
    let gone = false;
    api
      .call('scripts.source.get', script.running === version ? { id: script.id } : { id: script.id, version })
      .then((s) => !gone && setSource(s))
      .catch(() => {
      });
    return () => {
      gone = true;
    };
  }, [api, script.id, script.running, version]);

  const port = useRef<MessagePort | null>(null);
  const post = useCallback((message: object) => port.current?.postMessage(message), []);
  const context = useMemo(() => ({ subAccountId: api.subAccountId, screen: pathname.split('/')[3] ?? '', recordId: recordInPath(pathname) ?? null }), [api.subAccountId, pathname]);
  const contextRef = useRef(context);
  contextRef.current = context;
  useEffect(() => post({ type: 'context', context }), [context, post]);

  useEffect(() => {
    if (!source || hung) return;
    let lastAnswer = Date.now();
    const { onItems, onClicks, onAsk } = latest.current;
    const onMessage = (event: MessageEvent) => {
      const wrapper = frame.current?.contentWindow ?? null;
      if (!wrapper || event.source === null) return;
      const m = (typeof event.data === 'object' && event.data !== null ? event.data : {}) as Record<string, unknown>;
      if (event.source === wrapper) {
        if (m['type'] === 'gone') setHung(true);
        return;
      }
      if (event.source !== wrapper[0] || m['type'] !== 'ready' || port.current !== null) return;
      const channel = new MessageChannel();
      port.current = channel.port1;
      channel.port1.onmessage = onPort;
      wrapper[0].postMessage({ type: 'connect' }, '*', [channel.port2]);
      lastAnswer = Date.now();
      post({ type: 'run', source: source.source });
      post({ type: 'context', context: contextRef.current });
    };
    const onPort = (event: MessageEvent) => {
      const declared = latest.current.declared;
      const m = (typeof event.data === 'object' && event.data !== null ? event.data : {}) as Record<string, unknown>;
      lastAnswer = Date.now();
      const id = m['id'];
      const answer = (ok: boolean, body: object) => post({ type: 'result', id, ok, ...body });
      if (m['type'] === 'tools.call') void callTool(String(m['name']), m['input'], answer);
      else if (m['type'] === 'slots.add') {
        const item = (m['item'] ?? {}) as Record<string, unknown>;
        const slot = SLOTS.find((s) => s === item['slot']);
        if (!slot || !declared?.slots.some((d) => d.slot === slot) || typeof item['id'] !== 'string' || typeof item['label'] !== 'string') {
          answer(false, { error: { code: 'invalid_input', message: 'That slot is not one this script version declares.' } });
          return;
        }
        const url = typeof item['url'] === 'string' && /^https:\/\//.test(item['url']) ? item['url'] : null;
        const added: SlotItem = { scriptId: script.id, id: item['id'], slot, label: item['label'].slice(0, 80), url };
        onItems((all) => [...all.filter((i) => !(i.scriptId === script.id && i.id === added.id)), added]);
        answer(true, { result: null });
      } else if (m['type'] === 'slots.remove') {
        onItems((all) => all.filter((i) => !(i.scriptId === script.id && i.id === m['itemId'])));
        answer(true, { result: null });
      } else if (m['type'] === 'frame.show') {
        const show = m['how'] === 'widget' && declared?.slots.some((d) => d.slot === 'widget') === true;
        setWidget(show);
        answer(show || m['how'] === 'hidden', show || m['how'] === 'hidden' ? { result: null } : { error: { code: 'invalid_input', message: 'This script version declares no widget.' } });
      }
    };
    const callTool = async (name: string, raw: unknown, answer: (ok: boolean, body: object) => void) => {
      const input = typeof raw === 'object' && raw !== null ? { ...(raw as Record<string, unknown>) } : {};
      delete input['confirmed'];
      try {
        const result = await api.call('scripts.tools.call', { scriptId: script.id, name, input });
        answer(true, { result: result.result });
      } catch (caught) {
        const error = caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) });
        if (error.code !== 'approval_required') {
          answer(false, { error: { code: error.code, message: error.message } });
          return;
        }
        const approvalId = error.body.approval?.id ?? null;
        const create = await new Promise<boolean>((resolve) => onAsk({ scriptName: latest.current.name, tool: name, summary: error.message, count: countOf(input), resolve }));
        if (!create || approvalId === null) {
          if (approvalId !== null) void api.call('approvals.decide', { id: approvalId, decision: 'reject' }).catch(() => undefined);
          answer(false, { error: { code: 'not_now', message: 'The person chose Not now.' } });
          return;
        }
        try {
          await api.call('approvals.decide', { id: approvalId, decision: 'approve' });
          const result = await api.call('scripts.tools.call', { scriptId: script.id, name, input }, { approvalId });
          answer(true, { result: result.result });
        } catch (again) {
          const e = again instanceof ToolCallError ? again : new ToolCallError({ code: 'internal', message: String(again) });
          answer(false, { error: { code: e.code, message: e.message } });
        }
      }
    };
    window.addEventListener('message', onMessage);
    onClicks((itemId) => post({ type: 'click', id: itemId }));
    const beat = setInterval(() => {
      if (Date.now() - lastAnswer > HUNG_MS) {
        setHung(true);
        return;
      }
      post({ type: 'ping', at: Date.now() });
    }, HEARTBEAT_MS);
    return () => {
      window.removeEventListener('message', onMessage);
      port.current?.close();
      port.current = null;
      clearInterval(beat);
      onClicks(null);
      onItems((all) => all.filter((i) => i.scriptId !== script.id));
    };
  }, [source, hung, api, post, script.id]);

  if (!source || hung) return null;
  return (
    <iframe
      ref={frame}
      title={t('scripts.frame', { name: script.name })}
      sandbox={FRAME_SANDBOX}
      referrerPolicy="no-referrer"
      src={source.frame}
      onLoad={() => {
        loads.current += 1;
        if (loads.current > 1) setHung(true);
      }}
      data-testid="script-frame"
      data-script-id={script.id}
      data-version={version}
      className={widget ? 'fixed bottom-4 start-4 z-30 h-120 w-90 max-w-full rounded-lg border border-border bg-surface' : 'pointer-events-none fixed size-0 opacity-0'}
      aria-hidden={widget ? undefined : true}
      tabIndex={widget ? 0 : -1}
    />
  );
}

function countOf(input: Record<string, unknown>): number {
  const ids = input['ids'] ?? input['recordIds'];
  return Array.isArray(ids) ? ids.length : 1;
}

function ScriptCard({ pending, onDone }: { pending: Pending; onDone: () => void }) {
  const { t } = useApp();
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const card = ref.current;
    if (card && typeof card.showPopover === 'function') card.showPopover();
  }, []);
  const decide = (create: boolean) => {
    pending.resolve(create);
    onDone();
  };
  return (
    <div
      ref={ref}
      popover="manual"
      role="alertdialog"
      aria-label={t('scripts.card.title', { name: pending.scriptName })}
      data-testid="script-card"
      className="fixed inset-x-4 bottom-4 top-auto m-0 ms-auto flex max-w-100 flex-col gap-2 rounded-lg border border-accent-border bg-surface p-4 text-text sm:end-4 sm:start-auto"
    >
      <p className="text-body-medium">{t('scripts.card.title', { name: pending.scriptName })}</p>
      <p className="text-body text-text-secondary" data-testid="script-card-summary">
        {pending.summary}
      </p>
      <p className="text-small text-text-muted">{t('scripts.card.count', { count: pending.count })}</p>
      <div className="flex justify-end gap-2">
        <Button variant="ghost" size="sm" onClick={() => decide(false)} data-testid="script-card-dismiss">
          {t('assistant.card.notNow')}
        </Button>
        <Button variant="primary" size="sm" onClick={() => decide(true)} data-testid="script-card-create">
          {t('assistant.card.create')}
        </Button>
      </div>
    </div>
  );
}

export function ScriptSlotBar() {
  const banners = useScriptSlots('banner');
  const buttons = useScriptSlots('button');
  if (banners.items.length === 0 && buttons.items.length === 0) return null;
  return (
    <div className="flex flex-wrap items-center gap-2 border-b border-border bg-surface-subtle px-4 py-2 md:px-6" data-testid="script-slot-bar">
      {banners.items.map((item) => (
        <p key={`${item.scriptId}-${item.id}`} className="min-w-0 flex-1 text-body text-text" data-testid="script-banner">
          {item.label}
        </p>
      ))}
      {buttons.items.map((item) => (
        <Button key={`${item.scriptId}-${item.id}`} size="sm" variant="secondary" onClick={() => buttons.click(item)} data-testid="script-button">
          {item.label}
        </Button>
      ))}
    </div>
  );
}

export function ScriptMenuLinks() {
  const links = useScriptSlots('menu-link');
  if (links.items.length === 0) return null;
  return (
    <div className="flex flex-col gap-px pt-2" data-testid="script-menu-links">
      {links.items.map((item) =>
        item.url ? (
          <a key={`${item.scriptId}-${item.id}`} href={item.url} target="_blank" rel="noreferrer noopener" className="flex h-nav-item items-center gap-2 rounded-md px-2 text-body text-text-secondary hover:bg-hover hover:text-text">
            <Icon icon={ExternalLink} />
            <span className="truncate">{item.label}</span>
          </a>
        ) : (
          <button key={`${item.scriptId}-${item.id}`} type="button" onClick={() => links.click(item)} className="flex h-nav-item items-center gap-2 rounded-md px-2 text-start text-body text-text-secondary hover:bg-hover hover:text-text">
            <Icon icon={ExternalLink} />
            <span className="truncate">{item.label}</span>
          </button>
        ),
      )}
    </div>
  );
}

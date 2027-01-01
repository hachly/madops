// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Dialog, DialogContent, FieldRow, FieldRowsStacked, Icon, Input, Menu, MenuContent, MenuItem, MenuLabel, MenuTrigger, Notice, Skeleton, Tabs, TabsList, TabsTrigger, Tooltip } from '@mados/ui';
import { sameValue } from '@mados/shared';
import { Link, useLocation, useParams } from '@tanstack/react-router';
import { ArrowLeft, BookmarkPlus, CircleAlert, CircleCheck, Cloud, CloudCheck, HardDrive, History, LoaderCircle, Monitor, MonitorSmartphone, Moon, PencilRuler, Plus, Redo2, Save, Send, SlidersHorizontal, Smartphone, Undo2, X } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useCustomerWords } from '../../i18n/customer-words.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { contactKind } from '../../records/kinds.ts';
import { mayShow, useMay } from '../../shared/may.tsx';
import { SavedWithUnknownFields, useMergeCheck } from '../../shared/merge-fields.tsx';
import { useWholeList } from '../../shared/pages.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { WriteWithAi } from '../../shared/write-with-ai.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { blocksIn, useAct } from '../common.tsx';
import { BlockFields, isContentProp, isStyleProp } from './blocks.tsx';
import { Canvas, Tool, type Dragged } from './canvas.tsx';
import { tokensFor } from './canvas-look.ts';
import { forget, keep, readKept, useHistory, type KeptChanges, type Working } from './editor-state.ts';
import { blockAt, canHold, holderAt, insertAt, LAYOUT_TYPES, listAt, samePath, updateBlock, type Block, type ComponentSpec, type Path } from './email-document.ts';
import { ElementsPanel } from './elements-panel.tsx';
import { holdsPlacement, placement, PlacementPanel, SAVED_READS, SaveBlockDialog, SavedList } from './saved-blocks.tsx';
import { TEMPLATE_READS, type Template } from './templates-page.tsx';
import { SourceEditor, sourceModeOf } from './source-editor.tsx';
import { lineAdapter } from './write-adapters.ts';

const MAIL_APPS: Record<string, string> = { gmail: 'Gmail', outlook: 'Outlook', 'apple-mail': 'Apple Mail' };

type View = 'edit' | 'desktop' | 'mobile';

export function TemplateEditorScreen() {
  const { subAccountId, templateId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !templateId) return <ModulePage module="marketing" />;
  return <TemplateEditor key={templateId} subAccountId={subAccountId} templateId={templateId} />;
}

const workingOf = (tpl: Template): Working => ({ name: tpl.name, subject: tpl.subject, blocks: blocksIn(tpl.document) });

const draftOf = (tpl: Template): KeptChanges | null => (tpl.draft ? { name: tpl.draft.name, subject: tpl.draft.subject, blocks: blocksIn(tpl.draft.document), version: tpl.draft.version, at: tpl.draft.savedAt } : null);

type DraftState = 'idle' | 'saving' | 'saved' | 'failed';

const DRAFT_AFTER_MS = 1200;

const DRAFT_TOOLS = ['email-templates.drafts.save'] as const;

const inField = (target: EventTarget | null): boolean => target instanceof HTMLElement && (['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName) || target.closest('[role="dialog"]') !== null);

function TemplateEditor({ subAccountId, templateId }: { subAccountId: string; templateId: string }) {
  const { t, format } = useApp();
  const forCustomers = useCustomerWords();
  const act = useAct();
  const api = useApi();
  const backTo = useLocation({ select: (location) => location.state.backTo });
  const template = useToolQuery('email-templates.get', { id: templateId });
  const components = useToolQuery('builder.components.list', { kind: 'email' });
  const look = useToolQuery('builder.format.get', {});
  const saved = template.data ?? null;
  const specs: ComponentSpec[] = useMemo(() => components.data?.components ?? [], [components.data]);
  const brandTokens = useMemo(() => Object.fromEntries((look.data?.tokens ?? []).map((x) => [x.name, x.value ?? null])), [look.data]);
  const tokens = useMemo(() => tokensFor(brandTokens, saved?.usesBrandStyles ?? true), [brandTokens, saved?.usesBrandStyles]);
  const fieldTokens = useMemo(() => Object.fromEntries(Object.entries(tokens).flatMap(([k, v]) => (typeof v === 'string' ? [[k, v]] : []))), [tokens]);

  const history = useHistory({ name: '', subject: '', blocks: [] });
  const { now } = history;
  const savedBlocks = useWholeList('email-blocks.list', 'blocks', {});
  const savedById = useMemo(() => new Map(savedBlocks.rows.map((b) => [b.id, { name: b.name, blocks: blocksIn(b.document) }])), [savedBlocks.rows]);
  const [blockEdit, setBlockEdit] = useState<{ id: string; name: string; count: number } | null>(null);
  const blockHistory = useHistory({ name: '', subject: '', blocks: [] });
  const doc = blockEdit ? blockHistory : history;
  const docBlocks = doc.now.blocks;
  const [saving, setSaving] = useState<{ path: Path; block: Block } | null>(null);
  const [loaded, setLoaded] = useState<number | null>(null);
  const [selected, setSelected] = useState<Path | null>(null);
  const [editing, setEditing] = useState<Path | null>(null);
  const [dragged, setDragged] = useState<Dragged | null>(null);
  const [view, setView] = useState<View>('edit');
  const [dark, setDark] = useState(false);
  const [tiles, setTiles] = useState(false);
  const [panel, setPanel] = useState(true);
  const [testing, setTesting] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [offer, setOffer] = useState<KeptChanges | null>(null);
  const [keptHere, setKeptHere] = useState(true);
  const [draftState, setDraftState] = useState<DraftState>('idle');
  const [stale, setStale] = useState<number | null>(null);
  const draftHeld = useRef(false);
  const draftSaving = useRef<Promise<unknown> | null>(null);
  const draftWaiting = useRef<(() => void) | null>(null);
  const merge = useMergeCheck();
  const checkFields = merge.stops;
  const subjectField = useRef<HTMLInputElement | null>(null);
  const subjectNow = useRef(now.subject);
  subjectNow.current = now.subject;
  const sent = useRef<Working | null>(null);

  useEffect(() => {
    if (!saved || saved.version === loaded) return;
    const fresh = workingOf(saved);
    if (loaded === null) {
      history.reset(fresh);
      const server = draftOf(saved);
      draftHeld.current = server !== null;
      const kept = server ?? readKept(subAccountId, templateId);
      if (kept && !sameValue({ name: kept.name, subject: kept.subject, blocks: kept.blocks }, fresh)) setOffer(kept);
    } else if (!sent.current || !sameValue(fresh, sent.current)) {
      history.set(fresh);
    }
    sent.current = null;
    setLoaded(saved.version);
    void checkFields({ emailTemplateId: templateId, for: 'email' });
  }, [saved, loaded, checkFields, templateId, subAccountId, history]);

  const dirty = saved !== null && loaded !== null && !sameValue(now, workingOf(saved));

  useEffect(() => {
    if (loaded === null) return;
    if (offer && !dirty) return;
    if (!dirty) {
      forget(subAccountId, templateId);
      setKeptHere(true);
      return;
    }
    const timer = window.setTimeout(() => setKeptHere(keep(subAccountId, templateId, now, loaded)), 300);
    return () => window.clearTimeout(timer);
  }, [now, dirty, loaded, offer, subAccountId, templateId]);

  useEffect(() => {
    if (loaded === null || blockEdit) return;
    draftWaiting.current = null;
    if (offer && !dirty) return;
    if (!dirty && !draftHeld.current) return;
    const working = now;
    const saveDraft = () => {
      draftWaiting.current = null;
      if (dirty) keep(subAccountId, templateId, working, loaded);
      setDraftState('saving');
      const sending = (dirty
        ? api.change('email-templates.drafts.save', { id: templateId, name: working.name, subject: working.subject, document: working.blocks, version: loaded })
        : api.change('email-templates.drafts.discard', { id: templateId })
      ).then(
        (out) => {
          draftHeld.current = out.data.draft !== null;
          setDraftState('saved');
          if ('stale' in out.data && out.data.stale === true) setStale(out.data.version);
          api.cache.invalidate('email-templates.render', 'email-templates.get');
        },
        () => setDraftState('failed'),
      );
      draftSaving.current = sending;
      void sending.finally(() => {
        if (draftSaving.current === sending) draftSaving.current = null;
      });
    };
    draftWaiting.current = saveDraft;
    const timer = window.setTimeout(saveDraft, DRAFT_AFTER_MS);
    return () => window.clearTimeout(timer);
  }, [now, dirty, loaded, offer, blockEdit, api, subAccountId, templateId]);

  useEffect(() => () => draftWaiting.current?.(), []);

  const change = useCallback((next: Partial<Working>, key?: string) => history.set({ ...history.now, ...next }, key), [history]);
  const setBlocks = useCallback((blocks: Block[], key?: string) => doc.set({ ...doc.now, blocks }, key), [doc]);
  const select = useCallback((path: Path | null) => {
    setSelected(path);
    setEditing((e) => (e && path && samePath(e, path) ? e : null));
  }, []);

  const save = async () => {
    if (!saved) return;
    setBusy(true);
    setError(null);
    await draftSaving.current?.catch(() => undefined);
    const sending: Working = { ...now, name: now.name.trim() };
    sent.current = sending;
    const out = await act({
      tool: 'email-templates.update',
      input: { id: templateId, name: sending.name, subject: sending.subject, document: sending.blocks },
      done: (tpl) => t('money.email.saved', { version: tpl.version }),
      refresh: [...TEMPLATE_READS, ...SAVED_READS],
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (out) {
      draftHeld.current = false;
      setDraftState('idle');
      setStale(null);
    } else sent.current = null;
  };
  const restore = (version: number) =>
    void act({ tool: 'email-templates.versions.restore', input: { id: templateId, version }, done: (tpl) => t('money.email.restored', { version, now: tpl.version }), refresh: TEMPLATE_READS });

  const discard = async () => {
    forget(subAccountId, templateId);
    setOffer(null);
    if (!draftHeld.current) return;
    await draftSaving.current?.catch(() => undefined);
    await api.change('email-templates.drafts.discard', { id: templateId }, { keepalive: true }).then(
      () => {
        draftHeld.current = false;
        api.cache.invalidate('email-templates.render', 'email-templates.get');
      },
      () => setDraftState('failed'),
    );
  };

  const undo = useCallback(() => {
    const back = doc.undo();
    if (back && selected && !blockAt(back.blocks, selected)) select(null);
  }, [doc, selected, select]);
  const redo = useCallback(() => {
    const forward = doc.redo();
    if (forward && selected && !blockAt(forward.blocks, selected)) select(null);
  }, [doc, selected, select]);

  const openBlock = (id: string) => {
    const found = savedBlocks.data?.blocks.find((b) => b.id === id);
    if (!found) return;
    blockHistory.reset({ name: found.name, subject: '', blocks: blocksIn(found.document) });
    setBlockEdit({ id, name: found.name, count: found.usedBy.length });
    select(null);
    setView('edit');
  };
  const saveBlock = async () => {
    if (!blockEdit) return;
    setBusy(true);
    const out = await act({
      tool: 'email-blocks.update',
      input: { id: blockEdit.id, document: blockHistory.now.blocks },
      done: (b) => t('money.email.reusable.updated', { name: b.name, count: b.templatesUpdated }),
      refresh: [...SAVED_READS, ...TEMPLATE_READS],
    });
    setBusy(false);
    if (out) {
      setBlockEdit(null);
      select(null);
    }
  };
  const detach = async (blockId: string) => {
    setBusy(true);
    setError(null);
    const sending: Working = { ...now, name: now.name.trim() };
    sent.current = sending;
    const out = await act({
      tool: 'email-templates.update',
      input: { id: templateId, name: sending.name, subject: sending.subject, document: sending.blocks, detachBlockIds: [blockId] },
      done: (tpl) => t('money.email.reusable.detached', { version: tpl.version }),
      refresh: [...TEMPLATE_READS, ...SAVED_READS],
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (!out) sent.current = null;
    select(null);
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      if (!mod) return;
      const key = e.key.toLowerCase();
      if (key === 's') {
        e.preventDefault();
        if (blockEdit) {
          if (!busy) void saveBlock();
        } else if (dirty && !busy) void save();
      } else if ((key === 'z' || key === 'y') && !inField(e.target)) {
        e.preventDefault();
        if (key === 'y' || e.shiftKey) redo();
        else undo();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  const device = view === 'mobile' ? 'mobile' : 'desktop';
  const mode = view !== 'edit' && dark ? 'dark' : 'light';
  const { may, probe: mayProbe } = useMay(DRAFT_TOOLS);
  const seesDraft = mayShow(may, 'email-templates.drafts.save');
  const rendered = useToolQuery('email-templates.render', saved && may !== undefined ? { id: templateId, device, mode, ...(seesDraft ? { draft: true } : {}) } : null);

  const label = useCallback((type: string) => {
    const key = `money.email.block.${type}` as MessageKey;
    const words = t(key);
    return words === key ? (specs.find((s) => s.type === type)?.title ?? type) : words;
  }, [t, specs]);

  const starterProps = (type: string): Record<string, unknown> => {
    switch (type) {
      case 'heading':
        return { text: forCustomers('money.email.starter.heading') };
      case 'text':
        return { text: forCustomers('money.email.starter.text') };
      case 'button':
        return { text: forCustomers('money.email.starter.button'), href: 'https://example.com' };
      case 'image':
        return { src: '' };
      case 'footer':
        return { text: '{{sub_account.name|}}' };
      case 'html':
        return { html: '<p></p>' };
      case 'logo':
        return { align: 'center' };
      case 'video-link':
        return { href: '', src: '', label: forCustomers('money.email.canvas.playVideo') };
      case 'products':
        return { items: [], columns: '2', button: forCustomers('money.email.canvas.buyNow') };
      case 'review':
        return { text: forCustomers('money.email.canvas.reviewWords'), button: forCustomers('money.email.canvas.reviewButton'), href: '', stars: true };
      case 'faq':
        return { items: [{ question: forCustomers('money.email.starter.question'), answer: forCustomers('money.email.starter.answer') }] };
      default:
        return {};
    }
  };

  const add = (added: Block[]) => {
    const type = added[0]?.type ?? '';
    let parent: Path = [];
    let index = docBlocks.length;
    if (selected) {
      const block = blockAt(docBlocks, selected);
      const around = selected.slice(0, -1);
      const aroundHolder = holderAt(docBlocks, around);
      const ownHolder = block && LAYOUT_TYPES.has(block.type) ? holderAt(docBlocks, selected) : null;
      if (ownHolder && canHold(ownHolder, type) && block?.type !== 'columns') {
        parent = selected;
        index = listAt(docBlocks, selected).length;
      } else if (aroundHolder && canHold(aroundHolder, type)) {
        parent = around;
        index = (selected.at(-1) ?? 0) + 1;
      }
    }
    if (!canHold(holderAt(docBlocks, parent) ?? 'body', type)) return;
    setBlocks(insertAt(docBlocks, parent, index, added));
    select([...parent, index]);
    setTiles(false);
  };

  if (template.error?.code === 'not_found') return <div className="p-6"><Notice tone="warning" title={t('money.email.missing')} /></div>;
  if (template.error && !saved) return <div className="p-6"><Notice tone="danger" title={t('money.readError')} description={template.error.message} action={<Button size="sm" onClick={() => void template.refresh()}>{t('records.retry')}</Button>} /></div>;
  if (!saved) return <div className="flex flex-col gap-3 p-6" aria-busy="true"><Skeleton className="h-8 w-64" /><Skeleton className="h-96 w-full" /></div>;

  const block = selected ? blockAt(docBlocks, selected) : null;
  const sourceMode = blockEdit ? null : sourceModeOf(docBlocks);
  const source = sourceMode ? docBlocks[0] : undefined;
  const rawId = block?.props?.['blockId'];
  const placedId = typeof rawId === 'string' ? rawId : '';
  const spec = block ? specs.find((s) => s.type === block.type) : undefined;
  const trail: Path[] = selected ? selected.map((_, i) => selected.slice(0, i + 1)) : [];
  const checksPass = saved.checks.length > 0 && saved.checks.every((c) => c.passed);

  const checks = checksPass ? (
    <p className="flex items-center gap-1.5 text-small text-text-secondary" data-testid="template-checks">
      <Icon icon={CircleCheck} size="sm" className="text-success" />
      {t('money.email.checksPassed')}
    </p>
  ) : (
    <ul className="flex flex-col gap-1" aria-label={t('money.email.checks')} data-testid="template-checks">
      {[...new Set(saved.checks.filter((c) => !c.passed).map((c) => c.problem ?? ''))].map((problem) => {
        const failing = saved.checks.filter((c) => !c.passed && (c.problem ?? '') === problem);
        return (
          <li key={problem} className="text-small text-danger">
            {failing.length === saved.checks.length
              ? t('money.email.checkFailedEverywhere', { problem })
              : failing.map((c) => t('money.email.checkFailed', { client: MAIL_APPS[c.client] ?? c.client, device: t(`money.email.${c.device}`), mode: t(`money.email.${c.mode}`), problem })).join(' ')}
          </li>
        );
      })}
    </ul>
  );

  const state = busy ? (
    <><Icon icon={LoaderCircle} size="sm" className="animate-spin" />{t('money.email.state.saving')}</>
  ) : dirty ? (
    draftState === 'saving' ? (
      <><Icon icon={LoaderCircle} size="sm" className="animate-spin" />{t('money.email.state.draftSaving')}</>
    ) : draftState === 'saved' ? (
      <><Icon icon={Cloud} size="sm" />{t('money.email.state.draftSaved')}</>
    ) : keptHere ? (
      <><Icon icon={HardDrive} size="sm" />{t('money.email.state.kept')}</>
    ) : (
      <><Icon icon={CircleAlert} size="sm" className="text-warning" />{t('money.email.unsaved')}</>
    )
  ) : (
    <><Icon icon={CloudCheck} size="sm" className="text-success" />{t('money.email.state.saved', { version: saved.version })}</>
  );

  const sendTest = (
    <span className="inline-flex">
      <Button onClick={() => setTesting(true)} disabled={dirty} data-testid="send-test">
        <Icon icon={Send} size="sm" />
        <span className="max-md:sr-only">{t('money.email.sendTest')}</span>
      </Button>
    </span>
  );

  return (
    <div className="flex h-dvh flex-col bg-bg" data-testid="template-editor">
      {mayProbe}
      <header className="z-20 flex h-top-bar shrink-0 items-center gap-2 bg-surface px-3 shadow-top-bar">
        <Tooltip label={backTo?.label ?? t('money.email.title')}>
          <Button variant="ghost" size="sm" asChild>
            {backTo ? (
              <Link to={backTo.href} data-testid="editor-back">
                <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
                <span className="max-xl:sr-only">{backTo.label}</span>
              </Link>
            ) : (
              <Link to="/s/$subAccountId/email-templates" params={{ subAccountId }} data-testid="editor-back">
                <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
                <span className="max-xl:sr-only">{t('money.email.title')}</span>
              </Link>
            )}
          </Button>
        </Tooltip>
        <Input aria-label={t('money.email.name')} className="w-48 max-md:w-32" value={now.name} onChange={(e) => change({ name: e.target.value }, 'name')} data-testid="editor-name" />
        <div className="flex min-w-0 flex-1 items-center gap-1">
          <Input ref={subjectField} aria-label={t('money.email.subject')} placeholder={t('money.email.subject')} className="min-w-24 flex-1" value={now.subject} onChange={(e) => change({ subject: e.target.value }, 'subject')} data-testid="editor-subject" />
          <WriteWithAi
            compact
            adapter={lineAdapter(
              () => subjectField.current,
              () => subjectNow.current,
              (next) => {
                subjectNow.current = next;
                change({ subject: next });
              },
            )}
            example={t('money.email.writeAiSubject')}
            place={{ kind: 'email-subject' }}
            testId="editor-subject-write-ai"
          />
        </div>
        <span className="flex shrink-0 items-center gap-1.5 text-small text-text-muted max-lg:sr-only" role="status" aria-live="polite" data-testid="save-state" data-state={busy ? 'saving' : dirty ? 'unsaved' : 'saved'} data-draft={draftState}>
          {state}
        </span>
        {dirty ? <Tooltip label={t('money.email.state.testSaveFirst')}>{sendTest}</Tooltip> : sendTest}
        <Button variant="primary" onClick={() => void save()} disabled={busy || !dirty || !now.name.trim()} data-testid="template-save">
          <Icon icon={Save} size="sm" />
          {t('money.email.save')}
        </Button>
      </header>

      <div className="z-10 flex h-control-lg shrink-0 items-center gap-2 border-b border-border bg-surface px-3" role="toolbar" aria-label={t('money.email.canvas.toolbar')}>
        <Button size="sm" variant="ghost" className={cn('lg:hidden', (view !== 'edit' || sourceMode) && 'invisible')} aria-expanded={tiles} onClick={() => setTiles((v) => !v)} data-testid="tiles-toggle">
          <Icon icon={Plus} size="sm" />
          {t('money.email.addBlock')}
        </Button>
        <div className="flex flex-1 items-center justify-center gap-2">
          <Tabs value={view} onValueChange={(v) => setView(v as View)}>
            <TabsList aria-label={t('money.email.device')}>
              <TabsTrigger value="edit" data-testid="view-edit">
                <Icon icon={PencilRuler} size="sm" />
                <span className="max-sm:sr-only">{t('money.email.canvas.edit')}</span>
              </TabsTrigger>
              <TabsTrigger value="desktop" data-testid="preview-desktop">
                <Icon icon={Monitor} size="sm" />
                <span className="max-sm:sr-only">{t('money.email.desktop')}</span>
              </TabsTrigger>
              <TabsTrigger value="mobile" data-testid="preview-mobile">
                <Icon icon={Smartphone} size="sm" />
                <span className="max-sm:sr-only">{t('money.email.mobile')}</span>
              </TabsTrigger>
            </TabsList>
          </Tabs>
          <Tooltip label={t('money.email.canvas.darkPreview')}>
            <Button
              size="icon-sm"
              variant={dark && view !== 'edit' ? 'secondary' : 'ghost'}
              aria-label={t('money.email.canvas.darkPreview')}
              aria-pressed={dark && view !== 'edit'}
              onClick={() => {
                if (view === 'edit') {
                  setDark(true);
                  setView('desktop');
                } else setDark((d) => !d);
              }}
              data-testid="preview-dark"
            >
              <Icon icon={Moon} size="sm" />
            </Button>
          </Tooltip>
        </div>
        {block && view === 'edit' && !sourceMode ? (
          <Button size="sm" variant="ghost" className="lg:hidden" aria-expanded={panel} onClick={() => setPanel((v) => !v)} data-testid="block-panel-toggle">
            <Icon icon={SlidersHorizontal} size="sm" />
            <span className="max-sm:sr-only">{t('money.email.fields')}</span>
          </Button>
        ) : null}
        <Tooltip label={t('money.email.canvas.undo')} shortcut="⌘Z">
          <Button size="icon-sm" variant="ghost" aria-label={t('money.email.canvas.undo')} disabled={!doc.canUndo} onClick={undo} data-testid="editor-undo">
            <Icon icon={Undo2} size="sm" />
          </Button>
        </Tooltip>
        <Tooltip label={t('money.email.canvas.redo')} shortcut="⇧⌘Z">
          <Button size="icon-sm" variant="ghost" aria-label={t('money.email.canvas.redo')} disabled={!doc.canRedo} onClick={redo} data-testid="editor-redo">
            <Icon icon={Redo2} size="sm" />
          </Button>
        </Tooltip>
        <Menu>
          <Tooltip label={t('money.email.restore')}>
            <MenuTrigger asChild>
              <Button size="icon-sm" variant="ghost" aria-label={t('money.email.restore')} disabled={saved.version <= 1} data-testid="editor-versions">
                <Icon icon={History} size="sm" />
              </Button>
            </MenuTrigger>
          </Tooltip>
          <MenuContent align="end" className="max-h-80 overflow-y-auto">
            <MenuLabel>{t('money.email.version', { version: saved.version })}</MenuLabel>
            {Array.from({ length: Math.min(saved.version - 1, 50) }, (_, i) => saved.version - 1 - i).map((v) => (
              <MenuItem key={v} onSelect={() => restore(v)} data-testid={`restore-${v}`}>
                {t('money.email.canvas.restoreVersion', { version: v })}
              </MenuItem>
            ))}
          </MenuContent>
        </Menu>
      </div>

      {blockEdit ? (
        <div className="shrink-0 border-b border-border bg-surface px-3 py-2">
          <Notice
            tone="info"
            title={t('money.email.reusable.editingTitle', { name: blockEdit.name })}
            description={t('money.email.reusable.editingDescription', { count: blockEdit.count })}
            data-testid="block-editing"
            action={
              <div className="flex gap-2">
                <Button size="sm" variant="primary" disabled={busy} onClick={() => void saveBlock()} data-testid="block-editing-save">
                  {t('money.email.reusable.saveEverywhere')}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => { setBlockEdit(null); select(null); }} data-testid="block-editing-cancel">
                  {t('records.cancel')}
                </Button>
              </div>
            }
          />
        </div>
      ) : null}
      {error || merge.unknown || offer || stale !== null ? (
        <div className="flex shrink-0 flex-col gap-2 border-b border-border bg-surface px-3 py-2">
          {stale !== null ? (
            <Notice
              tone="warning"
              title={t('money.email.stale.title', { version: stale })}
              description={t('money.email.stale.description', { version: stale })}
              data-testid="draft-stale"
              action={<Button size="sm" variant="ghost" onClick={() => setStale(null)} data-testid="draft-stale-dismiss">{t('shell.close')}</Button>}
            />
          ) : null}
          {error ? <Notice tone="danger" title={t('money.email.refused')} description={error.message} action={<Button size="sm" variant="ghost" onClick={() => setError(null)}>{t('shell.close')}</Button>} /> : null}
          {merge.unknown ? <SavedWithUnknownFields fields={merge.unknown} held={merge.held} onDismiss={merge.clear} /> : null}
          {offer ? (
            <Notice
              tone="info"
              title={t('money.email.kept.title', { when: format.dateTime(new Date(offer.at)) })}
              {...(offer.version === saved.version ? {} : { description: t('money.email.kept.older', { version: offer.version, now: saved.version }) })}
              data-testid="kept-offer"
              action={
                <div className="flex gap-2">
                  <Button size="sm" variant="primary" onClick={() => { history.set({ name: offer.name, subject: offer.subject, blocks: offer.blocks }); setOffer(null); }} data-testid="kept-restore">
                    {t('money.email.kept.restore')}
                  </Button>
                  <Button size="sm" variant="ghost" onClick={() => void discard()} data-testid="kept-discard">
                    {t('money.email.kept.discard')}
                  </Button>
                </div>
              }
            />
          ) : null}
        </div>
      ) : null}

      <div className="relative flex min-h-0 flex-1">
        <aside className={cn('w-72 shrink-0 overflow-y-auto border-e border-border bg-surface', view !== 'edit' || sourceMode ? 'hidden' : tiles ? 'max-lg:absolute max-lg:inset-y-0 max-lg:start-0 max-lg:z-30 max-lg:shadow-lg' : 'max-lg:hidden')} aria-label={t('money.email.canvas.panel')}>
          {components.data ? (
            <ElementsPanel specs={specs} label={label} starterProps={starterProps} onAdd={add} onDrag={setDragged} saved={blockEdit ? undefined : <SavedList blocks={savedBlocks.data?.blocks ?? null} onAdd={add} onDrag={setDragged} />} />
          ) : (
            <Skeleton className="m-3 h-60" />
          )}
        </aside>

        <main className="min-w-0 flex-1 overflow-auto bg-surface-subtle" aria-label={t('money.email.canvas.email')} onClick={() => select(null)}>
          {sourceMode && source && view === 'edit' ? (
            <div className="flex h-full flex-col" onClick={(e) => e.stopPropagation()}>
              <SourceEditor
                mode={sourceMode}
                block={source}
                onChange={(props) => setBlocks([{ ...source, props }], 'source')}
                onDesign={() => {
                  const props = { ...source.props };
                  delete props['plain'];
                  delete props['code'];
                  setBlocks([{ ...source, props }]);
                }}
              />
            </div>
          ) : null}
          <div className={cn('px-6 pb-24 pt-12 max-sm:px-2', (view !== 'edit' || sourceMode) && 'hidden')}>
            <Canvas
              blocks={docBlocks}
              saved={savedBlocks.data ? savedById : undefined}
              extraTools={(path, b) =>
                blockEdit || b.type === 'column' ? null : (
                  <Tool label={t('money.email.reusable.saveAs')} icon={BookmarkPlus} disabled={holdsPlacement(b)} testId="block-save" onClick={() => setSaving({ path, block: b })} />
                )
              }
              tokens={tokens}
              label={label}
              selected={selected}
              onSelect={select}
              editing={editing}
              onEdit={(path) => {
                setEditing(path);
                if (path) {
                  setSelected(path);
                  setPanel(false);
                }
              }}
              onChange={setBlocks}
              dragged={dragged}
              onDrag={setDragged}
            />
          </div>
          <div className={cn('flex h-full flex-col items-center gap-3 p-6 max-sm:p-2', view === 'edit' && 'hidden')} onClick={(e) => e.stopPropagation()}>
            {dirty ? <Notice tone="info" className="w-full max-w-200" title={t('money.email.unsaved')} description={t('money.email.unsavedDescription')} action={<Button size="sm" variant="primary" disabled={busy || !now.name.trim()} onClick={() => void save()}>{t('money.email.save')}</Button>} /> : null}
            {rendered.error ? <ReadNotice title={t('money.readError')} error={rendered.error} /> : null}
            {rendered.data ? (
              <iframe
                title={t('money.email.previewOf', { name: saved.name })}
                sandbox=""
                srcDoc={rendered.data.html}
                className={cn('min-h-160 flex-1 rounded-md border border-border bg-surface shadow-sm', device === 'mobile' ? 'w-96 max-w-full' : 'w-full max-w-200', mode === 'dark' ? 'scheme-dark' : 'scheme-light')}
                data-testid="template-preview"
                data-device={device}
                data-mode={mode}
              />
            ) : (
              <Skeleton className="h-160 w-full max-w-200" />
            )}
            {checks}
          </div>
        </main>

        <aside
          className={cn('w-80 shrink-0 overflow-y-auto border-s border-border bg-surface', view !== 'edit' || sourceMode ? 'hidden' : block && panel ? 'max-lg:absolute max-lg:inset-y-0 max-lg:end-0 max-lg:z-30 max-lg:max-w-full max-lg:shadow-lg' : 'max-lg:hidden')}
          aria-label={t('money.email.fields')}
          data-testid="block-panel"
        >
          {block && selected ? (
            <FieldRowsStacked.Provider value={true}>
            <div className="flex flex-col gap-4 p-4">
              <div className="flex items-start gap-2">
                <nav className="flex min-w-0 flex-1 flex-wrap items-center gap-1 text-small" aria-label={t('money.email.canvas.trail')}>
                  {trail.map((p, i) => {
                    const b = blockAt(docBlocks, p);
                    const last = i === trail.length - 1;
                    return (
                      <span key={p.join('-')} className="flex items-center gap-1">
                        {i > 0 ? <span className="text-text-placeholder" aria-hidden>/</span> : null}
                        {last ? (
                          <span className="text-body-medium text-text" aria-current="location">{label(b?.type ?? '')}</span>
                        ) : (
                          <button type="button" className="text-text-muted underline-offset-2 hover:text-text hover:underline" onClick={() => select(p)} data-testid={`trail-${p.join('-')}`}>
                            {label(b?.type ?? '')}
                          </button>
                        )}
                      </span>
                    );
                  })}
                </nav>
                <Button size="icon-sm" variant="ghost" className="max-lg:hidden" aria-label={t('shell.close')} onClick={() => select(null)} data-testid="block-panel-close">
                  <Icon icon={X} size="sm" />
                </Button>
                <Button size="icon-sm" variant="ghost" className="lg:hidden" aria-label={t('shell.close')} onClick={() => setPanel(false)} data-testid="block-panel-hide">
                  <Icon icon={X} size="sm" />
                </Button>
              </div>
              {block.type === 'block' ? (
                <PlacementPanel saved={savedBlocks.data?.blocks.find((x) => x.id === placedId) ?? null} busy={busy} onEditEverywhere={() => openBlock(placedId)} onDetach={() => void detach(placedId)} />
              ) : spec ? (
                <>
                  {spec.props.some(isContentProp) ? (
                    <section className="flex flex-col gap-1" aria-label={t('money.email.canvas.content')}>
                      <h3 className="text-caption-medium text-text-muted">{t('money.email.canvas.content')}</h3>
                      <BlockFields key={`content-${selected.join('.')}`} heading={false} only={isContentProp} block={block} spec={spec} tokens={fieldTokens} onChange={(props) => setBlocks(updateBlock(docBlocks, selected, (b) => ({ ...b, props })), `props:${selected.join('-')}`)} />
                    </section>
                  ) : null}
                  {spec.props.some(isStyleProp) ? (
                    <section className="flex flex-col gap-1" aria-label={t('money.email.canvas.style')}>
                      <h3 className="text-caption-medium text-text-muted">{t('money.email.canvas.style')}</h3>
                      <BlockFields key={`style-${selected.join('.')}`} heading={false} only={isStyleProp} block={block} spec={spec} tokens={fieldTokens} onChange={(props) => setBlocks(updateBlock(docBlocks, selected, (b) => ({ ...b, props })), `props:${selected.join('-')}`)} />
                    </section>
                  ) : null}
                  {spec.props.some((p) => p.name === 'show') ? (
                    <section className="flex flex-col gap-2" aria-label={t('money.email.show.title')}>
                      <h3 className="text-caption-medium text-text-muted">{t('money.email.show.title')}</h3>
                      <div className="flex flex-wrap gap-1" role="group" aria-label={t('money.email.show.title')} data-testid="field-show">
                        {(['all', 'desktop', 'phone'] as const).map((value) => {
                          const now = block.props?.['show'] === 'desktop' || block.props?.['show'] === 'phone' ? block.props['show'] : 'all';
                          return (
                            <Button
                              key={value}
                              size="sm"
                              variant={now === value ? 'secondary' : 'ghost'}
                              aria-pressed={now === value}
                              onClick={() =>
                                setBlocks(
                                  updateBlock(docBlocks, selected, (b) => {
                                    const props = { ...b.props };
                                    if (value === 'all') delete props['show'];
                                    else props['show'] = value;
                                    return { ...b, props };
                                  }),
                                )
                              }
                              data-testid={`field-show-${value}`}
                            >
                              <Icon icon={value === 'desktop' ? Monitor : value === 'phone' ? Smartphone : MonitorSmartphone} size="sm" />
                              {t(`money.email.show.${value}`)}
                            </Button>
                          );
                        })}
                      </div>
                    </section>
                  ) : null}
                </>
              ) : (
                <p className="text-small text-text-muted">{t('money.email.noFields')}</p>
              )}
            </div>
            </FieldRowsStacked.Provider>
          ) : (
            <div className="flex flex-col gap-2 p-4" data-testid="email-panel">
              <h2 className="text-caption-medium text-text-muted">{t('money.email.checks')}</h2>
              {checks}
            </div>
          )}
        </aside>
      </div>
      <TestDialog open={testing} template={saved} onClose={() => setTesting(false)} />
      <SaveBlockDialog
        block={saving?.block ?? null}
        onClose={() => setSaving(null)}
        onSaved={(made) => {
          if (saving && !blockEdit) {
            const parent = saving.path.slice(0, -1);
            if (canHold(holderAt(docBlocks, parent) ?? 'body', 'block') && blockAt(docBlocks, saving.path) === saving.block) {
              setBlocks(updateBlock(docBlocks, saving.path, () => placement(made.id)));
            }
          }
          setSaving(null);
        }}
      />
    </div>
  );
}

function TestDialog({ open, template, onClose }: { open: boolean; template: Template; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [to, setTo] = useState('');
  const [contactId, setContactId] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const addresses = to
    .split(/[\s,;]+/)
    .map((x) => x.trim())
    .filter(Boolean);
  const send = async () => {
    setError(null);
    const out = await act({
      tool: 'email-templates.send-test',
      input: { id: template.id, to: addresses, ...(contactId ? { contactId } : {}) },
      done: (r) => t('money.email.testSent', { count: r.emails.length }),
      refresh: [],
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    if (out) onClose();
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.email.sendTest')} closeLabel={t('shell.close')} data-testid="test-dialog">
        <div className="flex flex-col gap-3">
          {error?.beyond('to') ? <Notice tone="danger" title={t('money.email.testRefused')} description={error.beyond('to')} /> : null}
          <FieldRow label={t('money.email.to')} htmlFor="test-to" error={error?.fieldMessage('to') ?? null}>
            <Input id="test-to" type="email" multiple autoFocus value={to} onChange={(e) => setTo(e.target.value)} data-testid="test-to" />
          </FieldRow>
          <FieldRow label={t('money.email.asContact')} htmlFor="test-contact">
            <RecordPicker id="test-contact" kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('money.email.asContact')} clearable />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={addresses.length === 0} onClick={() => void send()} data-testid="test-submit">
              <Icon icon={Send} size="sm" />
              {t('money.email.send')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, cn, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Textarea } from '@mados/ui';
import ImageExtension from '@tiptap/extension-image';
import { TableKit } from '@tiptap/extension-table';
import { EditorContent, useEditor, useEditorState, type Editor, type JSONContent, type TextSerializer } from '@tiptap/react';
import { NodeSelection } from '@tiptap/pm/state';
import StarterKit from '@tiptap/starter-kit';
import type { TemplateCard } from '@mados/shared/templates';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import {
  ArrowLeft,
  Bold,
  Check,
  Eye,
  Image,
  Italic,
  List,
  ListOrdered,
  Minus,
  Plus,
  Quote,
  Receipt,
  Redo2,
  Scissors,
  Send,
  Sigma,
  Strikethrough,
  Table,
  Trash2,
  Underline,
  Undo2,
  Users,
  Wallet,
  type LucideIcon,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type DragEvent } from 'react';
import { ReadCache, useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { contactKind } from '../../records/kinds.ts';
import { MergeFieldPicker } from '../../shared/merge-fields.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { editorAdapter, WriteWithAi } from '../../shared/write-with-ai.tsx';
import { usePhone } from '../../shared/use-phone.ts';
import { TemplatePickerButton } from '../../shared/templates/template-picker.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { errorOf, useAct } from '../common.tsx';
import { MediaPicker } from '../media-picker.tsx';
import { PdfView } from '../pdf-view.tsx';
import { DocumentDialog, DOCUMENT_READS, type Draft } from './documents.tsx';
import { useGivenCurrency } from './commerce-data.ts';
import { CurrencyWait } from './invoice-preview.tsx';
import { draftOfGiven, LinesEditor, linesInput, useLinePricing, type LineDraft } from './lines-editor.tsx';
import { EditorWorldContext, FillableNode, KIND_ICONS, LineItemsNode, MergeChips, MergeFieldNode, PageBreakNode, TotalsNode } from './prose-nodes.tsx';
import { RoleChip } from './prose-view.tsx';
import { chipsToMergeFields, FILL_KINDS, fillableOf, fillablesOf, keptParts, mergeFieldsToChips, newFieldId, proseFromBlocks, proseOf, roleColour, rolesOf, starterProse, withRoles, type FillKind, type ProseNode } from './prose.ts';
import { blocksIn } from '../common.tsx';
import { LinkButton } from '../../messaging/helpdesk/rich-text.tsx';

type Payment = 'none' | 'on-sign' | 'invoice-after';
const PAYMENTS: readonly Payment[] = ['none', 'on-sign', 'invoice-after'];
type Panel = 'add' | 'roles' | 'payment';

const RECORD_FIELDS: readonly { path: string; label: MessageKey }[] = [
  { path: 'opportunity.name', label: 'money.docEditor.field.opportunityName' },
  { path: 'opportunity.value', label: 'money.docEditor.field.opportunityValue' },
  { path: 'company.name', label: 'money.docEditor.field.companyName' },
];

const SHEET =
  'min-h-96 text-body text-text outline-none [&_a]:text-text-accent [&_a]:underline [&_blockquote]:border-s-2 [&_blockquote]:border-border-strong [&_blockquote]:ps-3 [&_blockquote]:text-text-secondary [&_h1]:mb-3 [&_h1]:text-title-lg [&_h2]:mb-2 [&_h2]:mt-4 [&_h2]:text-title-md [&_h3]:mb-2 [&_h3]:mt-3 [&_h3]:text-title-sm [&_hr]:my-4 [&_hr]:border-border [&_img]:max-w-full [&_li]:ms-5 [&_ol]:list-decimal [&_p]:my-1.5 [&_table]:my-3 [&_table]:w-full [&_table]:border-collapse [&_td]:border [&_td]:border-border-strong [&_td]:p-1.5 [&_td]:align-top [&_th]:border [&_th]:border-border-strong [&_th]:bg-chip [&_th]:p-1.5 [&_th]:text-start [&_ul]:list-disc [&_.selectedCell]:bg-selected';

const SHEET_TEXT: Readonly<Record<string, TextSerializer>> = {
  mergeField: ({ node }) => {
    const path = String(node.attrs['path'] ?? '');
    const fallback: unknown = node.attrs['fallback'];
    return typeof fallback === 'string' ? `{{${path}|${fallback}}}` : `{{${path}}}`;
  },
  fillable: () => '',
  pageBreak: () => '',
  lineItems: () => '',
  totals: () => '',
};

const afterFirstSave = new Map<string, 'send' | 'preview'>();

export function DocumentEditorScreen() {
  const { subAccountId, templateId, documentId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (api && subAccountId && documentId) return <DraftEditorLoad key={documentId} subAccountId={subAccountId} documentId={documentId} />;
  if (!api || !subAccountId || !templateId) return <ModulePage module="payments" />;
  return <TemplateEditorLoad key={templateId} subAccountId={subAccountId} templateId={templateId === 'new' ? null : templateId} />;
}

const loading = (
  <div className="flex flex-col gap-3 p-6" aria-busy="true">
    <Skeleton className="h-8 w-64" />
    <Skeleton className="h-96 w-full" />
  </div>
);

function DraftEditorLoad({ subAccountId, documentId }: { subAccountId: string; documentId: string }) {
  const { t } = useApp();
  const read = useToolQuery('payments.documents.get', { id: documentId });
  const [draft, setDraft] = useState<Draft | null>(null);
  useEffect(() => {
    if (read.data?.draft) setDraft({ ...read.data, draft: read.data.draft });
  }, [read.data]);
  if (draft) return <PaperEditor subAccountId={subAccountId} templateId={null} saved={{ title: draft.title, payment: draft.payment, items: draft.draft.items, body: draft.draft.body }} draft={draft} />;
  if (read.error) return <div className="p-6"><ReadNotice title={t('money.readError')} error={read.error} /></div>;
  if (!read.data || read.data.draft) return loading;
  return (
    <div className="p-6">
      <Notice
        tone="warning"
        title={t('money.docDraft.over')}
        action={
          <Button size="sm" asChild>
            <Link to="/s/$subAccountId/payments" params={{ subAccountId }} search={{ type: 'documents' }}>
              {t('records.rail.documents')}
            </Link>
          </Button>
        }
        data-testid="draft-over"
      />
    </div>
  );
}

function TemplateEditorLoad({ subAccountId, templateId }: { subAccountId: string; templateId: string | null }) {
  const { t } = useApp();
  const template = useToolQuery('payments.documents.templates.get', templateId ? { id: templateId } : null);
  if (templateId && template.error && !template.data) return <div className="p-6"><ReadNotice title={t('money.readError')} error={template.error} /></div>;
  if (templateId && !template.data) return loading;
  return <PaperEditor subAccountId={subAccountId} templateId={templateId} saved={template.data ?? null} draft={null} />;
}

type Template = ToolOutput<'payments.documents.templates.get'>;
type Saved = Pick<Template, 'title' | 'payment' | 'items' | 'body'> & Partial<Pick<Template, 'version'>>;

const contentOf = (of: Saved | null) => of && JSON.stringify([of.title, of.payment, of.items, of.body]);

function PaperEditor({ subAccountId, templateId, saved, draft }: { subAccountId: string; templateId: string | null; saved: Saved | null; draft: Draft | null }) {
  const { t } = useApp();
  const act = useAct();
  const api = useApi();
  const navigate = useNavigate();
  const client = t('money.template.client');
  const words = saved?.body;
  const initial = useMemo<JSONContent>(() => {
    if (words === undefined) return starterProse('', client);
    return proseOf(words) ?? proseFromBlocks(blocksIn(typeof words === 'object' && words !== null ? (words as { body?: unknown }).body : []));
  }, [words, client]);
  const [title, setTitle] = useState(saved?.title ?? '');
  const [payment, setPayment] = useState<Payment>(saved?.payment ?? 'none');
  const [lines, setLines] = useState<LineDraft[]>(() => (saved ? saved.items.map(draftOfGiven) : []));
  const [given, setGiven] = useState(saved?.items);
  const place = useGivenCurrency(given);
  const [extraRoles, setExtraRoles] = useState<string[]>([]);
  const [fieldsFor, setFieldsFor] = useState<string>(() => rolesOf(initial)[0] ?? client);
  const phone = usePhone();
  const [panel, setPanel] = useState<Panel | null>(phone && draft ? null : 'add');
  const togglePanel = (of: Panel) => setPanel((now) => (now === of ? null : of));
  const [changed, setDirty] = useState(false);
  const dirty = saved === null || changed;
  const paperId = draft?.id ?? templateId;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [picking, setPicking] = useState(false);
  const [preview, setPreview] = useState<{ pdf: string | null; contactId: string | null; open: boolean }>({ pdf: null, contactId: null, open: false });
  const [then] = useState(() => {
    const step = templateId === null ? undefined : afterFirstSave.get(templateId);
    if (templateId !== null) afterFirstSave.delete(templateId);
    return step;
  });
  const [sending, setSending] = useState(then === 'send');
  const [touched, setTouched] = useState(false);
  const leave = () => void navigate({ to: '/s/$subAccountId/payments', params: { subAccountId }, search: { type: draft ? 'documents' : 'document-templates' } });
  const guard = useLeaveGuard(() => changed, { save: async () => (await save()) !== null });
  const editorRef = useRef<Editor | null>(null);

  const editor = useEditor({
    extensions: [
      StarterKit.configure({ heading: { levels: [1, 2, 3] }, code: false, codeBlock: false, link: { openOnClick: false, autolink: true } }),
      ImageExtension,
      TableKit.configure({ table: { resizable: false } }),
      FillableNode,
      PageBreakNode,
      LineItemsNode,
      TotalsNode,
      MergeChips,
      MergeFieldNode,
    ],
    content: mergeFieldsToChips(initial as ProseNode),
    editorProps: {
      attributes: { class: SHEET, 'aria-label': t('money.docEditor.page'), 'aria-multiline': 'true', role: 'textbox', 'data-testid': 'document-sheet' },
      handleDrop: (view, event) => {
        const raw = event.dataTransfer?.getData(DRAG_TYPE);
        if (!raw) return false;
        const at = view.posAtCoords({ left: event.clientX, top: event.clientY });
        if (!at) return false;
        event.preventDefault();
        const content = JSON.parse(raw) as JSONContent;
        editorRef.current?.chain().focus().insertContentAt(at.pos, content).run();
        return true;
      },
    },
    onUpdate: () => setDirty(true),
    immediatelyRender: true,
  });
  editorRef.current = editor;

  const held = useRef(contentOf(saved));
  useEffect(() => {
    if (!saved || changed || contentOf(saved) === held.current) return;
    held.current = contentOf(saved);
    editor.commands.setContent(mergeFieldsToChips(initial as ProseNode), { emitUpdate: false });
    setTitle(saved.title);
    setPayment(saved.payment);
    setLines(saved.items.map(draftOfGiven));
    setGiven(saved.items);
  }, [saved]);

  const startFrom = async (card: TemplateCard) => {
    try {
      if (card.source === 'built-in') {
        const { starters } = await api.call('payments.documents.templates.list', {});
        const starter = starters.find((s) => s.id === card.id);
        const doc = proseOf(starter?.body);
        if (!starter || !doc) return;
        editor.commands.setContent(mergeFieldsToChips(withRoles(doc, { Client: client, Business: t('money.docEditor.business') })));
        if (!title.trim()) setTitle(starter.title);
      } else {
        const from = await api.call('payments.documents.templates.get', { id: card.id });
        const doc = proseOf(from.body) ?? proseFromBlocks(blocksIn(typeof from.body === 'object' && from.body !== null ? (from.body as { body?: unknown }).body : []));
        editor.commands.setContent(mergeFieldsToChips(withRoles(doc, {})));
        if (!title.trim()) setTitle(from.title);
        setPayment(from.payment);
        if (lines.length === 0) {
          setLines(from.items.map(draftOfGiven));
          setGiven(from.items);
        }
      }
      setTouched(true);
      setDirty(true);
    } catch (caught) {
      setError(errorOf(caught));
    }
  };

  const state = useEditorState({
    editor,
    selector: ({ editor: e }) => {
      if (!e) return null;
      const sel = e.state.selection;
      const field = sel instanceof NodeSelection && sel.node.type.name === 'fillable' ? fillableOf(sel.node.attrs) : null;
      return {
        field,
        style: e.isActive('heading', { level: 1 }) ? 'h1' : e.isActive('heading', { level: 2 }) ? 'h2' : e.isActive('heading', { level: 3 }) ? 'h3' : 'p',
        bold: e.isActive('bold'),
        italic: e.isActive('italic'),
        underline: e.isActive('underline'),
        strike: e.isActive('strike'),
        bullet: e.isActive('bulletList'),
        ordered: e.isActive('orderedList'),
        quote: e.isActive('blockquote'),
        link: e.isActive('link'),
        table: e.isActive('table'),
        doc: e.getJSON(),
      };
    },
  });

  const roles = useMemo(() => {
    const seen = rolesOf(state?.doc ?? initial);
    for (const r of [...extraRoles, fieldsFor]) if (r.trim() !== '' && !seen.includes(r)) seen.push(r);
    return seen;
  }, [state?.doc, initial, extraRoles, fieldsFor]);
  const counts = useMemo(() => {
    const out = new Map<string, number>();
    for (const f of fillablesOf(state?.doc ?? initial)) out.set(f.role, (out.get(f.role) ?? 0) + 1);
    return out;
  }, [state?.doc, initial]);
  const { nameOf } = useLinePricing(place.currency ?? '');
  const items = lines.map((l) => ({ description: nameOf(l), quantity: l.quantity }));
  const offered = useToolQuery('merge-fields.list', { for: 'message' });
  const labels = useMemo(() => new Map((offered.data?.fields ?? []).map((f) => [f.name, f.label] as const)), [offered.data]);

  const save = async (next?: 'send' | 'preview'): Promise<string | null> => {
    if (!editor) return null;
    setBusy(true);
    setError(null);
    const body = { format: 1, kind: 'print' as const, body: [...keptParts(saved?.body), { type: 'prose', props: { doc: chipsToMergeFields(editor.getJSON() as ProseNode) } }] };
    const input = { title: title.trim() || t('money.docEditor.untitled'), body, items: linesInput(lines, place.currency, false, t('money.lines.item')), payment };
    const onError = (caught: ToolCallError) => {
      setError(caught);
      return true;
    };
    if (draft) {
      const kept = await act({ tool: 'payments.documents.update', input: { id: draft.id, ...input }, done: (d) => t('money.docDraft.saved', { title: d.title }), refresh: DOCUMENT_READS, onError });
      setBusy(false);
      if (!kept?.draft) return null;
      held.current = contentOf({ ...kept, ...kept.draft });
      api.cache.seed(ReadCache.key('payments.documents.get', { id: kept.id }), kept);
      setDirty(false);
      return kept.id;
    }
    const out = await act({
      tool: templateId ? 'payments.documents.templates.update' : 'payments.documents.templates.create',
      input: templateId ? { id: templateId, ...input } : input,
      done: (tp) => t('money.template.saved', { title: tp.title, version: tp.version }),
      refresh: DOCUMENT_READS,
      onError,
    });
    setBusy(false);
    if (!out) return null;
    held.current = contentOf(out);
    api.cache.seed(ReadCache.key('payments.documents.templates.get', { id: out.id }), out);
    setDirty(false);
    if (!templateId && next) afterFirstSave.set(out.id, next);
    if (!templateId) void navigate({ to: '/s/$subAccountId/payments/documents/templates/$templateId', params: { subAccountId, templateId: out.id }, replace: true, ignoreBlocker: true });
    return out.id;
  };

  const previewRequest = useRef(0);
  const showPreview = async (contactId: string | null) => {
    const request = ++previewRequest.current;
    const id = dirty || !paperId ? await save('preview') : paperId;
    if (!paperId || !id || request !== previewRequest.current) return;
    setPreview({ pdf: null, contactId, open: true });
    try {
      const out = draft ? await api.call('payments.documents.pdf', { id }) : await api.call('payments.documents.templates.preview', { id, ...(contactId ? { contactId } : {}) });
      if (request === previewRequest.current) setPreview({ pdf: out.pdfBase64, contactId, open: true });
    } catch (caught) {
      if (request !== previewRequest.current) return;
      setPreview({ pdf: null, contactId, open: false });
      setError(errorOf(caught));
    }
  };

  const previewed = useRef(false);
  useEffect(() => {
    if (then !== 'preview' || previewed.current) return;
    previewed.current = true;
    void showPreview(null);
  });

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
        e.preventDefault();
        if (!busy) void save();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  if (!editor || !state) return null;
  const insert = (content: JSONContent) => editor.chain().focus().insertContent(content).run();
  const field = (kind: FillKind): JSONContent => ({ type: 'fillable', attrs: { id: newFieldId(), kind, role: fieldsFor, required: kind !== 'checkbox', label: '', options: kind === 'dropdown' ? [t('money.docEditor.optionN', { n: 1 }), t('money.docEditor.optionN', { n: 2 })] : [] } });
  const setField = (attrs: Record<string, unknown>) => editor.chain().focus().updateAttributes('fillable', attrs).run();

  return (
    <EditorWorldContext.Provider value={{ roles, items, labels }}>
      <div className="flex h-full min-h-0 flex-col" data-testid="document-editor">
        <header className="flex flex-wrap items-center gap-2 border-b border-border px-4 py-2">
          <Button variant="ghost" size="sm" onClick={leave} data-testid="editor-back">
            <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            {t(draft ? 'records.rail.documents' : 'money.docEditor.back')}
          </Button>
          <Input
            aria-label={t('money.document.title')}
            placeholder={t('money.docEditor.untitled')}
            className="w-72 max-w-full"
            value={title}
            onChange={(e) => {
              setTitle(e.target.value);
              setDirty(true);
            }}
            data-testid="template-title"
          />
          {draft ? <Badge tone="neutral">{t('money.document.status.draft')}</Badge> : saved?.version ? <Badge tone="neutral">{t('money.docEditor.version', { version: saved.version })}</Badge> : null}
          <span className="text-small text-text-muted" aria-live="polite">
            {dirty ? t('money.docEditor.unsaved') : null}
          </span>
          <span className="flex-1" />
          <Button variant="ghost" size="sm" onClick={() => void showPreview(null)} disabled={busy} data-testid="template-preview">
            <Icon icon={Eye} size="sm" />
            {t('money.template.preview')}
          </Button>
          <Button size="sm" onClick={() => void save()} disabled={busy} data-testid="template-save">
            {t('money.docEditor.save')}
          </Button>
          <Button
            variant="primary"
            size="sm"
            disabled={busy}
            onClick={() =>
              void (async () => {
                const id = dirty || !paperId ? await save('send') : paperId;
                if (id && paperId) setSending(true);
              })()
            }
            data-testid="template-send"
          >
            <Icon icon={Send} size="sm" />
            {t('money.docEditor.requestSignature')}
          </Button>
        </header>
        {error ? (
          <div className="px-4 pt-2">
            <Notice tone="danger" title={t(draft ? 'money.estimate.refused' : 'money.template.refused')} description={error.message} />
          </div>
        ) : null}
        <div className="flex min-h-0 flex-1 flex-col md:flex-row">
          <aside className={cn('flex shrink-0 flex-col border-b border-border md:flex-row md:border-e md:border-b-0', panel && 'md:w-80')} aria-label={t('money.docEditor.tools')}>
            <nav className={cn('flex gap-1 border-border p-1.5 md:flex-col', panel && 'max-md:border-b md:border-e')} aria-label={t('money.docEditor.tools')}>
              <RailButton icon={Plus} label={t('money.docEditor.panel.add')} active={panel === 'add'} onClick={() => togglePanel('add')} />
              <RailButton icon={Users} label={t('money.docEditor.panel.roles')} active={panel === 'roles'} onClick={() => togglePanel('roles')} />
              <RailButton icon={Wallet} label={t('money.docEditor.panel.payment')} active={panel === 'payment'} onClick={() => togglePanel('payment')} />
            </nav>
            <div className={cn('flex max-h-80 min-w-0 flex-1 flex-col gap-4 overflow-y-auto p-3 md:max-h-none', panel === null && 'hidden')}>
              {panel === 'add' ? (
                <>
                  <section className="flex flex-col gap-2" aria-labelledby="add-fields">
                    <h3 id="add-fields" className="text-small-medium text-text-secondary">
                      {t('money.docEditor.fields')}
                    </h3>
                    <div className="flex flex-col gap-1.5">
                      <span id="fields-for-label" className="text-small text-text-secondary">
                        {t('money.docEditor.fieldsFor')}
                      </span>
                      <div role="group" aria-labelledby="fields-for-label" className="flex flex-wrap gap-1.5" data-testid="fields-for">
                        {roles.map((r) => (
                          <button
                            key={r}
                            type="button"
                            aria-pressed={r === fieldsFor}
                            onClick={() => setFieldsFor(r)}
                            className={cn(
                              'inline-flex h-control-sm max-w-full items-center gap-1 rounded-full px-2.5 text-small focus-visible:outline-2 focus-visible:outline-focus',
                              roleColour(roles, r),
                              r === fieldsFor ? 'font-medium ring-2 ring-focus' : 'hover:ring-1 hover:ring-border-strong',
                            )}
                            data-testid="fields-for-role"
                            data-role={r}
                          >
                            {r === fieldsFor ? <Icon icon={Check} size="sm" /> : null}
                            <span className="truncate">{r}</span>
                            {(counts.get(r) ?? 0) === 0 ? <span className="sr-only">{t('money.docEditor.noFields')}</span> : null}
                          </button>
                        ))}
                        <Button size="icon-sm" variant="ghost" className="rounded-full" aria-label={t('money.docEditor.newRole')} title={t('money.docEditor.newRole')} onClick={() => setPanel('roles')} data-testid="fields-for-add-role">
                          <Icon icon={Plus} size="sm" />
                        </Button>
                      </div>
                    </div>
                    <div className="grid grid-cols-2 gap-1.5">
                      {FILL_KINDS.map((kind) => (
                        <PaletteItem key={kind} icon={KIND_ICONS[kind]} label={t(`money.docEditor.kind.${kind}` as MessageKey)} content={field(kind)} onAdd={insert} colour={roleColour(roles, fieldsFor)} testId={`add-field-${kind}`} />
                      ))}
                    </div>
                  </section>
                  <section className="flex flex-col gap-2" aria-labelledby="add-blocks">
                    <h3 id="add-blocks" className="text-small-medium text-text-secondary">
                      {t('money.docEditor.blocks')}
                    </h3>
                    <div className="grid grid-cols-2 gap-1.5">
                      <PaletteItem icon={Receipt} label={t('money.docEditor.productList')} content={{ type: 'lineItems' }} onAdd={insert} testId="add-line-items" />
                      <PaletteItem icon={Sigma} label={t('money.docEditor.totals')} content={{ type: 'totals' }} onAdd={insert} testId="add-totals" />
                      <PaletteItem icon={Scissors} label={t('money.docEditor.pageBreak')} content={{ type: 'pageBreak' }} onAdd={insert} testId="add-page-break" />
                      <PaletteItem icon={Minus} label={t('money.docEditor.divider')} content={{ type: 'horizontalRule' }} onAdd={insert} testId="add-divider" />
                      <PaletteButton icon={Table} label={t('money.docEditor.table')} onClick={() => editor.chain().focus().insertTable({ rows: 3, cols: 3, withHeaderRow: true }).run()} testId="add-table" />
                      <PaletteButton icon={Image} label={t('money.docEditor.image')} onClick={() => setPicking(true)} testId="add-image" />
                    </div>
                  </section>
                </>
              ) : null}
              {panel === 'roles' ? (
                <RolesPanel
                  roles={roles}
                  counts={counts}
                  onPick={(role) => {
                    setFieldsFor(role);
                    setPanel('add');
                  }}
                  onAdd={(role) => {
                    setExtraRoles([...extraRoles, role]);
                    setFieldsFor(role);
                  }}
                  onRename={(from, to) => {
                    renameRole(editor, from, to);
                    setExtraRoles(extraRoles.map((r) => (r === from ? to : r)));
                    if (fieldsFor === from) setFieldsFor(to);
                  }}
                />
              ) : null}
              {panel === 'payment' ? (
                <section className="flex flex-col gap-3" aria-labelledby="payment-title">
                  <label id="payment-title" htmlFor="template-payment" className="text-small-medium text-text-secondary">
                    {t('money.template.payment')}
                  </label>
                  <Select
                    value={payment}
                    onValueChange={(v) => {
                      setPayment(v as Payment);
                      setDirty(true);
                    }}
                  >
                    <SelectTrigger id="template-payment" data-testid="template-payment">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {PAYMENTS.map((p) => (
                        <SelectItem key={p} value={p}>
                          {t(`money.template.payment.${p}` as MessageKey)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <h3 className="text-small-medium text-text-secondary">{t('money.template.items')}</h3>
                  {place.currency === null ? (
                    <CurrencyWait error={place.error} retry={place.retry} />
                  ) : (
                    <LinesEditor
                      lines={lines}
                      onChange={(next) => {
                        setLines(next);
                        setDirty(true);
                      }}
                      currency={place.currency}
                      optionalLines
                      repeats={payment !== 'none'}
                      narrow
                    />
                  )}
                </section>
              ) : null}
            </div>
          </aside>
          <main className="flex min-h-0 min-w-0 flex-1 flex-col bg-bg">
            <div role="toolbar" aria-label={t('money.docEditor.toolbar')} className="glass sticky top-0 z-10 flex flex-wrap items-center gap-0.5 border-b border-border px-2 py-1">
              <ToolButton icon={Undo2} label={t('helpdesk.editor.undo')} onClick={() => editor.chain().focus().undo().run()} />
              <ToolButton icon={Redo2} label={t('helpdesk.editor.redo')} onClick={() => editor.chain().focus().redo().run()} />
              <span className="mx-1 h-5 w-px bg-border" />
              <Select
                value={state.style}
                onValueChange={(v) => {
                  const chain = editor.chain().focus();
                  if (v === 'p') chain.setParagraph().run();
                  else chain.setHeading({ level: Number(v.slice(1)) as 1 | 2 | 3 }).run();
                }}
              >
                <SelectTrigger className="h-control w-36" aria-label={t('money.docEditor.style')} data-testid="text-style">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="p">{t('money.docEditor.styleText')}</SelectItem>
                  <SelectItem value="h1">{t('money.docEditor.styleH1')}</SelectItem>
                  <SelectItem value="h2">{t('money.docEditor.styleH2')}</SelectItem>
                  <SelectItem value="h3">{t('money.docEditor.styleH3')}</SelectItem>
                </SelectContent>
              </Select>
              <ToolButton icon={Bold} label={t('helpdesk.editor.bold')} active={state.bold} onClick={() => editor.chain().focus().toggleBold().run()} />
              <ToolButton icon={Italic} label={t('helpdesk.editor.italic')} active={state.italic} onClick={() => editor.chain().focus().toggleItalic().run()} />
              <ToolButton icon={Underline} label={t('money.docEditor.underline')} active={state.underline} onClick={() => editor.chain().focus().toggleUnderline().run()} />
              <ToolButton icon={Strikethrough} label={t('money.docEditor.strike')} active={state.strike} onClick={() => editor.chain().focus().toggleStrike().run()} />
              <span className="mx-1 h-5 w-px bg-border" />
              <ToolButton icon={List} label={t('helpdesk.editor.bullets')} active={state.bullet} onClick={() => editor.chain().focus().toggleBulletList().run()} />
              <ToolButton icon={ListOrdered} label={t('helpdesk.editor.numbers')} active={state.ordered} onClick={() => editor.chain().focus().toggleOrderedList().run()} />
              <ToolButton icon={Quote} label={t('helpdesk.editor.quote')} active={state.quote} onClick={() => editor.chain().focus().toggleBlockquote().run()} />
              <LinkButton editor={editor} active={state.link} />
              <ToolButton icon={Image} label={t('money.docEditor.image')} onClick={() => setPicking(true)} />
              <TableTool editor={editor} active={state.table} />
              <span className="mx-1 h-5 w-px bg-border" />
              <Menu>
                <MenuTrigger asChild>
                  <Button size="sm" variant="ghost" data-testid="record-fields-open">
                    {t('money.docEditor.recordFields')}
                  </Button>
                </MenuTrigger>
                <MenuContent onCloseAutoFocus={(e) => e.preventDefault()}>
                  {RECORD_FIELDS.map((f) => (
                    <MenuItem key={f.path} onSelect={() => editor.chain().focus().insertContent({ type: 'mergeField', attrs: { path: f.path, fallback: null } }).run()}>
                      {t(f.label)}
                    </MenuItem>
                  ))}
                </MenuContent>
              </Menu>
              <MergeFieldPicker onPick={(text) => editor.chain().focus().insertContent(mergeFieldsToChips({ type: 'doc', content: [{ type: 'paragraph', content: [{ type: 'text', text }] }] }).content?.[0]?.content as JSONContent[]).run()} />
              <span className="mx-1 h-5 w-px bg-border" />
              <WriteWithAi compact adapter={editorAdapter(() => editorRef.current, SHEET_TEXT)} example={t('money.docEditor.writeAiExample')} place={{ kind: 'document' }} testId="document-write-ai" />
            </div>
            <div className="min-h-0 flex-1 overflow-y-auto px-2 py-6 md:px-8">
              {!paperId && !touched ? (
                <div className="mx-auto mb-4 flex w-full max-w-3xl flex-wrap items-center gap-2">
                  <span className="text-small text-text-secondary">{t('money.docEditor.startFrom')}</span>
                  <TemplatePickerButton type="document" size="sm" onChoose={(card) => void startFrom(card)} testId="starters" />
                </div>
              ) : null}
              <div className="mx-auto w-full max-w-3xl rounded-sm border border-border bg-surface px-6 py-10 shadow-card md:px-16 md:py-14">
                <EditorContent editor={editor} />
              </div>
            </div>
          </main>
          {state.field ? (
            <aside className="flex w-full shrink-0 flex-col gap-3 border-t border-border p-3 md:w-72 md:border-s md:border-t-0" aria-label={t('money.docEditor.fieldSettings')} data-testid="field-settings">
              <h3 className="text-body-medium">{t(`money.docEditor.kind.${state.field.kind}` as MessageKey)}</h3>
              <FieldRow label={t('money.docEditor.filledBy')} htmlFor="field-role">
                <Select value={state.field.role} onValueChange={(role) => setField({ role })}>
                  <SelectTrigger id="field-role" data-testid="field-role">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {roles.map((r) => (
                      <SelectItem key={r} value={r}>
                        {r}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              <FieldRow label={t('money.docEditor.label')} htmlFor="field-label">
                <Input id="field-label" value={state.field.label} placeholder={t(`money.docEditor.kind.${state.field.kind}` as MessageKey)} onChange={(e) => setField({ label: e.target.value })} data-testid="field-label" />
              </FieldRow>
              {state.field.kind !== 'date' ? (
                <label className="flex items-center justify-between gap-2 text-body">
                  {t('money.docEditor.required')}
                  <Switch checked={state.field.required} onCheckedChange={(required) => setField({ required })} data-testid="field-required" />
                </label>
              ) : null}
              {state.field.kind === 'dropdown' ? (
                <FieldRow label={t('money.docEditor.options')} htmlFor="field-options">
                  <Textarea
                    id="field-options"
                    value={state.field.options.join('\n')}
                    onChange={(e) => setField({ options: [...new Set(e.target.value.split('\n').map((o) => o.trim()).filter((o) => o !== ''))] })}
                    data-testid="field-options"
                  />
                </FieldRow>
              ) : null}
              <Button variant="ghost" size="sm" className="self-start" onClick={() => editor.chain().focus().deleteSelection().run()} data-testid="field-delete">
                <Icon icon={Trash2} size="sm" />
                {t('money.docEditor.removeField')}
              </Button>
            </aside>
          ) : null}
        </div>
        <MediaPicker
          open={picking}
          onOpenChange={setPicking}
          accept="image/*"
          onPick={(files) => {
            let chain = editor.chain().focus();
            for (const file of files) chain = chain.setImage({ src: file.url, alt: file.name });
            chain.run();
          }}
        />
        <Dialog open={preview.open} onOpenChange={(open) => {
          if (!open) previewRequest.current++;
          setPreview((now) => ({ ...now, open }));
        }}>
          <DialogContent title={t('money.template.preview')} closeLabel={t('shell.close')} className="sm:max-w-3xl" data-testid="template-preview-dialog">
            {draft ? null : (
              <div className="flex flex-wrap items-end gap-2">
                <div className="min-w-0 flex-1 basis-48">
                  <RecordPicker id="preview-contact" kind={contactKind} value={preview.contactId} onChange={(id) => void showPreview(id)} label={t('money.template.previewFor')} clearable />
                </div>
              </div>
            )}
            {preview.pdf ? <PdfView base64={preview.pdf} label={t('money.template.preview')} /> : <Skeleton className="h-96 w-full" />}
          </DialogContent>
        </Dialog>
        {paperId ? <DocumentDialog open={sending} onClose={() => setSending(false)} templateId={templateId} {...(draft ? { draft, onSent: leave } : {})} /> : null}
        {guard.question}
      </div>
    </EditorWorldContext.Provider>
  );
}

const DRAG_TYPE = 'application/x-mados-document-node';

function RailButton({ icon, label, active, onClick }: { icon: LucideIcon; label: string; active: boolean; onClick: () => void }) {
  return (
    <Button size="icon-sm" variant={active ? 'secondary' : 'ghost'} aria-label={label} aria-pressed={active} title={label} onClick={onClick}>
      <Icon icon={icon} size="sm" />
    </Button>
  );
}

function ToolButton({ icon, label, active = false, onClick }: { icon: LucideIcon; label: string; active?: boolean; onClick: () => void }) {
  return (
    <Button size="icon-sm" variant={active ? 'secondary' : 'ghost'} aria-label={label} aria-pressed={active} title={label} onClick={onClick}>
      <Icon icon={icon} size="sm" />
    </Button>
  );
}

function PaletteItem({ icon, label, content, onAdd, colour, testId }: { icon: LucideIcon; label: string; content: JSONContent; onAdd: (c: JSONContent) => void; colour?: string; testId: string }) {
  return (
    <button
      type="button"
      draggable
      onDragStart={(e: DragEvent<HTMLButtonElement>) => {
        e.dataTransfer.setData(DRAG_TYPE, JSON.stringify(content));
        e.dataTransfer.effectAllowed = 'copy';
      }}
      onClick={() => onAdd(content)}
      className={cn('flex h-9 cursor-grab items-center gap-1.5 rounded-sm border border-border px-2 text-small pointer-coarse:h-control hover:bg-hover focus-visible:outline-2 focus-visible:outline-focus', colour)}
      data-testid={testId}
    >
      <Icon icon={icon} size="sm" />
      <span className="truncate">{label}</span>
    </button>
  );
}

function PaletteButton({ icon, label, onClick, testId }: { icon: LucideIcon; label: string; onClick: () => void; testId: string }) {
  return (
    <button type="button" onClick={onClick} className="flex h-9 items-center gap-1.5 rounded-sm border border-border px-2 text-small pointer-coarse:h-control hover:bg-hover focus-visible:outline-2 focus-visible:outline-focus" data-testid={testId}>
      <Icon icon={icon} size="sm" />
      <span className="truncate">{label}</span>
    </button>
  );
}

function TableTool({ editor, active }: { editor: Editor; active: boolean }) {
  const { t } = useApp();
  if (!active) return null;
  const run = (fn: (c: ReturnType<Editor['chain']>) => ReturnType<Editor['chain']>) => fn(editor.chain().focus()).run();
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button size="sm" variant="ghost" data-testid="table-menu">
          <Icon icon={Table} size="sm" />
          {t('money.docEditor.table')}
        </Button>
      </MenuTrigger>
      <MenuContent>
        <MenuItem onSelect={() => run((c) => c.addRowAfter())}>{t('money.docEditor.rowAfter')}</MenuItem>
        <MenuItem onSelect={() => run((c) => c.addColumnAfter())}>{t('money.docEditor.columnAfter')}</MenuItem>
        <MenuItem onSelect={() => run((c) => c.deleteRow())}>{t('money.docEditor.deleteRow')}</MenuItem>
        <MenuItem onSelect={() => run((c) => c.deleteColumn())}>{t('money.docEditor.deleteColumn')}</MenuItem>
        <MenuItem onSelect={() => run((c) => c.mergeOrSplit())}>{t('money.docEditor.mergeCells')}</MenuItem>
        <MenuItem onSelect={() => run((c) => c.deleteTable())}>{t('money.docEditor.deleteTable')}</MenuItem>
      </MenuContent>
    </Menu>
  );
}

function renameRole(editor: Editor, from: string, to: string) {
  const tr = editor.state.tr;
  editor.state.doc.descendants((node, pos) => {
    if (node.type.name === 'fillable' && node.attrs['role'] === from) tr.setNodeMarkup(pos, undefined, { ...node.attrs, role: to });
  });
  editor.view.dispatch(tr);
}

function RolesPanel({ roles, counts, onPick, onAdd, onRename }: { roles: readonly string[]; counts: ReadonlyMap<string, number>; onPick: (role: string) => void; onAdd: (role: string) => void; onRename: (from: string, to: string) => void }) {
  const { t } = useApp();
  const [adding, setAdding] = useState('');
  const [editing, setEditing] = useState<{ from: string; to: string } | null>(null);
  return (
    <section className="flex flex-col gap-3" aria-labelledby="roles-title">
      <h3 id="roles-title" className="text-small-medium text-text-secondary">
        {t('money.docEditor.panel.roles')}
      </h3>
      <ul className="flex flex-col gap-1.5" data-testid="roles-list">
        {roles.map((r) => (
          <li key={r} className="flex flex-col gap-1 rounded-md border border-border p-2" data-testid="role-row" data-role={r} data-fields={counts.get(r) ?? 0}>
            {editing?.from === r ? (
              <form
                className="flex flex-1 gap-1"
                onSubmit={(e) => {
                  e.preventDefault();
                  const to = editing.to.trim();
                  if (to !== '' && to !== r && !roles.includes(to)) onRename(r, to);
                  setEditing(null);
                }}
              >
                <Input autoFocus aria-label={t('money.docEditor.roleName')} value={editing.to} maxLength={60} onChange={(e) => setEditing({ from: r, to: e.target.value })} />
                <Button size="sm" type="submit">
                  {t('money.docEditor.rename')}
                </Button>
              </form>
            ) : (
              <>
                <span className="flex items-center gap-2">
                  <RoleChip roles={roles} role={r} />
                  <span className="flex-1" />
                  <Button size="sm" variant="ghost" onClick={() => setEditing({ from: r, to: r })} aria-label={t('money.docEditor.renameRole', { role: r })}>
                    {t('money.docEditor.rename')}
                  </Button>
                </span>
                {(counts.get(r) ?? 0) === 0 ? (
                  <span className="flex flex-col items-start gap-1.5" data-testid="role-no-fields">
                    <Badge tone="warning">{t('money.docEditor.noFields')}</Badge>
                    <span className="text-caption text-text-muted">{t('money.docEditor.noFieldsHint')}</span>
                    <Button size="sm" variant="secondary" onClick={() => onPick(r)}>
                      {t('money.docEditor.addFieldsFor', { role: r })}
                    </Button>
                  </span>
                ) : (
                  <span className="text-small text-text-muted">{t('money.docEditor.fieldCount', { count: counts.get(r) ?? 0 })}</span>
                )}
              </>
            )}
          </li>
        ))}
      </ul>
      <form
        className="flex gap-1"
        onSubmit={(e) => {
          e.preventDefault();
          const role = adding.trim();
          if (role !== '' && !roles.includes(role)) onAdd(role);
          setAdding('');
        }}
      >
        <Input aria-label={t('money.docEditor.newRole')} value={adding} maxLength={60} onChange={(e) => setAdding(e.target.value)} data-testid="role-new" />
        <Button size="sm" type="submit" data-testid="role-add">
          {t('money.docEditor.addRole')}
        </Button>
      </form>
    </section>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Dialog, DialogContent, Icon, Notice, Tabs, TabsList, TabsTrigger } from '@mados/ui';
import type { TemplateCard } from '@mados/shared/templates';
import { Code } from 'lucide-react';
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { errorOf } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useConfirm } from '../../automation/workflows/confirm.tsx';
import { asWritten, EmailEditor, linesHtml, textOf, type EmailEditorHandle } from '../../conversations/rich-email.tsx';
import type { Block } from '../../money/email/email-document.ts';
import { sourceModeOf } from '../../money/email/source-editor.tsx';
import { EMAIL_TEMPLATES, useListed } from '../listed-picker.tsx';
import { MergeFieldPicker } from '../merge-fields.tsx';
import { TemplateField } from '../templates/template-picker.tsx';
import { editorAdapter, WriteWithAi } from '../write-with-ai.tsx';
import { HtmlCode, HtmlPreview } from './html-code.tsx';

const WAYS = ['write', 'html', 'template'] as const;
export type Way = (typeof WAYS)[number];

export interface EmailWords {
  body: string;
  html: string;
  subject: string;
  previewText: string;
  emailTemplateId: string;
}

export type EmailChange = { [K in keyof EmailWords]?: string | undefined };

interface WaysProps {
  label: string;
  value: EmailWords;
  onChange: (change: EmailChange, soon: boolean) => void;
  readOnly: boolean;
  write?: ReactNode;
  picked?: readonly [Way | null, (way: Way | null) => void];
}

const plain = (html: string): boolean => !/<(?!\/?p>)/.test(html);

const designed = (html: string): boolean => html !== '' && asWritten(html) !== html;

export function EmailWays({ label, value, onChange, readOnly, write, picked: given }: WaysProps) {
  const { t } = useApp();
  const { body, html, emailTemplateId } = value;
  const opened = useState<Way | null>(null);
  const [picked, setPicked] = given ?? opened;
  const confirm = useConfirm();
  const ask = async (title: string) => (await confirm.ask({ title, confirm: t('automation.confirm.change.go') })) !== false;
  const own = useRef({ html: '', designed: false });
  if (html !== own.current.html) own.current = { html, designed: designed(html) };
  const way: Way = emailTemplateId ? 'template' : picked === 'template' ? picked : own.current.designed ? 'html' : (picked ?? 'write');
  const typed = (change: EmailChange, soon: boolean) => {
    own.current = { html: change.html ?? '', designed: false };
    setPicked(way);
    onChange(change, soon);
  };

  const go = async (next: Way) => {
    if (next === way) return;
    const loses = emailTemplateId !== '' || (next === 'write' && designed(html));
    if (loses && !(await ask(t(`shared.email.lose.${emailTemplateId ? 'template' : 'design'}`)))) return;
    if (emailTemplateId) onChange({ emailTemplateId: undefined, previewText: undefined }, false);
    else if (loses) onChange(wordsOf(asWritten(html)), false);
    own.current.designed = false;
    setPicked(next);
  };
  const choose = async (card: TemplateCard | null) => {
    if (card && (body.trim() || html) && !(await ask(t('shared.email.lose.words')))) return;
    onChange(card ? { emailTemplateId: card.id, body: undefined, html: undefined } : { emailTemplateId: undefined, previewText: undefined }, false);
    if (!card) setPicked('template');
  };
  return (
    <div className={cn('flex min-w-0 flex-col', !write && 'gap-2')} data-testid="email-ways">
      {confirm.dialog}
      <Tabs value={way} className={write ? 'px-3' : ''} onValueChange={(next) => void go(next as Way)}>
        <TabsList aria-label={label}>
          {WAYS.map((one) => (
            <TabsTrigger key={one} value={one} className="min-w-control justify-center" disabled={readOnly && one !== way} data-testid={`email-way-${one}`}>
              {t(`shared.email.way.${one}`)}
            </TabsTrigger>
          ))}
        </TabsList>
      </Tabs>
      {write ? <div className={way === 'write' ? 'contents' : 'hidden'}>{write}</div> : null}
      {way === 'write' && write ? null : (
        <div className={cn('flex min-w-0 flex-col gap-2', write && 'p-3')}>
          {way === 'write' ? <Write label={label} body={body} html={html} readOnly={readOnly} onChange={typed} /> : null}
          {way === 'html' ? (
            <Html html={html || (body.trim() ? linesHtml(body) : '')} readOnly={readOnly} onChange={typed} />
          ) : null}
          {way === 'template' ? (
            <Template
              value={value}
              readOnly={readOnly}
              onChoose={(card) => void choose(card)}
              onDetach={(change) => {
                setPicked(null);
                onChange(change, false);
              }}
            />
          ) : null}
        </div>
      )}
    </div>
  );
}

function wordsOf(html: string): EmailChange {
  if (!plain(html)) return { html, body: undefined };
  const lines = new DOMParser().parseFromString(html, 'text/html').querySelectorAll('p');
  return { html: undefined, body: [...lines].map((line) => line.textContent).join('\n') };
}

function Write({ label, body, html, readOnly, onChange }: { label: string; body: string; html: string; readOnly: boolean; onChange: WaysProps['onChange'] }) {
  const { t } = useApp();
  const editor = useRef<EmailEditorHandle | null>(null);
  const ready = useCallback((next: EmailEditorHandle | null) => {
    editor.current = next;
  }, []);
  const said = html || body;
  const own = useRef(said);
  const drawn = useRef(0);
  if (said !== own.current) {
    own.current = said;
    drawn.current += 1;
  }
  const change = () => {
    const now = editor.current;
    if (!now) return;
    const written = now.isEmpty ? '' : now.getHTML();
    const next: EmailChange = plain(written) ? { html: undefined, body: written && textOf(now) } : { html: written, body: undefined };
    own.current = next.html ?? next.body ?? '';
    onChange(next, true);
  };
  const ai = editorAdapter(() => editor.current);
  return (
    <>
      <div className="flex flex-col rounded-md border border-border-control bg-surface">
        <EmailEditor
          key={drawn.current}
          toolbar={{ position: 'top', className: 'border-b border-border px-2 py-1' }}
          testId="email-write"
          initialText={body}
          {...(html ? { initialHtml: html } : {})}
          label={label}
          placeholder=""
          readOnly={readOnly}
          onChange={change}
          onSend={() => undefined}
          onReady={ready}
        />
      </div>
      {readOnly ? null : (
        <div className="flex flex-wrap items-center gap-1">
          <MergeFieldPicker for="email" onPick={(field) => editor.current?.chain().focus().insertContent({ type: 'text', text: field }).run()} />
          <WriteWithAi adapter={{ ...ai, insert: (text) => ai.insert(editor.current?.state.selection.$from.parent.textContent ? `\n${text}` : text) }} place={{ kind: 'email-body' }} testId="send-write-ai" example={t('shared.email.aiWrite')} />
        </div>
      )}
    </>
  );
}

function Html({ html, readOnly, onChange }: { html: string; readOnly: boolean; onChange: WaysProps['onChange'] }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  return (
    <>
      {html && !open ? <HtmlPreview html={html} className="h-80" /> : null}
      <Button variant="secondary" className="self-start" onClick={() => setOpen(true)} data-testid="email-html-open">
        <Icon icon={Code} size="sm" />
        {t(readOnly ? 'shared.email.html.see' : html ? 'shared.email.html.edit' : 'shared.email.html.paste')}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent title={t('shared.email.way.html')} closeLabel={t('shell.close')} className="top-6 max-w-7xl" data-testid="email-html-dialog">
          <HtmlCode html={html} readOnly={readOnly} onChange={(next, soon) => onChange({ html: next || undefined, body: undefined }, soon)} />
        </DialogContent>
      </Dialog>
    </>
  );
}

function Template({ value, readOnly, onChoose, onDetach }: { value: EmailWords; readOnly: boolean; onChoose: (card: TemplateCard | null) => void; onDetach: (change: EmailChange) => void }) {
  const { t } = useApp();
  const api = useApi();
  const id = value.emailTemplateId;
  const list = useToolQuery('email-templates.list', { limit: 200 }).data;
  const named = useListed(EMAIL_TEMPLATES, id ? [id] : []);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const gone = named.gone(id);
  const card: TemplateCard | null = id
    ? (list?.cards.find((c) => c.id === id) ?? { id, type: 'email', name: named.name(id) ?? (gone ? t('shared.record.gone') : ''), description: null, category: null, tags: [], source: 'saved', updatedAt: null, preview: { kind: 'none' } })
    : null;
  const now = useRef<{ value: EmailWords; onDetach: typeof onDetach } | null>(null);
  useEffect(() => {
    now.current = readOnly ? null : { value, onDetach };
    return () => {
      now.current = null;
    };
  });
  const detach = async () => {
    setBusy(true);
    setProblem(null);
    try {
      const [template, drawn] = await Promise.all([
        api.call('email-templates.get', { id }),
        api.call('email-templates.render', { id, mergeFields: 'as-written', ...(value.previewText ? { previewText: value.previewText } : {}) }),
      ]);
      setBusy(false);
      if (now.current?.value.emailTemplateId !== id || now.current.value.previewText !== value.previewText) return;
      const words = sourceModeOf(template.document as readonly Block[]) === 'plain' ? { body: drawn.text } : { html: drawn.html, body: undefined };
      now.current.onDetach({ ...words, emailTemplateId: undefined, previewText: undefined, ...(now.current.value.subject.trim() ? {} : { subject: drawn.subject }) });
    } catch (error) {
      setProblem(errorOf(error).message);
      setBusy(false);
    }
  };
  return (
    <>
      <TemplateField type="email" sources={['saved', 'shared-item']} value={card} onChange={onChoose} clearable disabled={readOnly} placeholder={t('automation.panel.send.noTemplate')} testId="send-email-template" />
      {id && !readOnly && !gone ? (
        <Button size="sm" variant="ghost" className="self-start" disabled={busy} onClick={() => void detach()} data-testid="email-template-detach">
          {t('shared.email.detach')}
        </Button>
      ) : null}
      {problem ? <Notice tone="danger" title={problem} /> : null}
    </>
  );
}

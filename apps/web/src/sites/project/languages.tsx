// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton, Textarea } from '@mados/ui';
import { Plus } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { PROJECT_READS } from '../common.tsx';
import type { Project, SiteNode, SitePage } from '../types.ts';
import { ReadNotice } from '../../settings/access.tsx';

const LANGUAGE_CODES = [
  'ar', 'bg', 'bn', 'ca', 'cs', 'cy', 'da', 'de', 'el', 'en', 'es', 'et', 'fa', 'fi', 'fil', 'fr', 'ga', 'he', 'hi', 'hr', 'hu', 'id', 'is', 'it', 'ja', 'ko', 'lt',
  'lv', 'ms', 'mt', 'nb', 'nl', 'pl', 'pt', 'ro', 'ru', 'sk', 'sl', 'sr', 'sv', 'sw', 'ta', 'th', 'tr', 'uk', 'ur', 'vi', 'zh',
] as const;

const TRANSLATED: ReadonlySet<string> = new Set(['text', 'title', 'label', 'alt', 'src', 'message', 'html']);

function textsOf(body: readonly SiteNode[], base = 'body'): [string, string][] {
  const out: [string, string][] = [];
  body.forEach((node, i) => {
    const at = `${base}.${i}`;
    for (const [name, value] of Object.entries(node.props ?? {})) if (TRANSLATED.has(name) && typeof value === 'string' && value.trim() !== '') out.push([`${at}.${name}`, value]);
    for (const pair of textsOf(node.children ?? [], `${at}.children`)) out.push(pair);
  });
  return out;
}

function withTexts(body: readonly SiteNode[], texts: Readonly<Record<string, string>>, base = 'body'): SiteNode[] {
  return body.map((node, i) => {
    const at = `${base}.${i}`;
    const props = { ...(node.props ?? {}) };
    for (const name of Object.keys(props)) {
      const text = texts[`${at}.${name}`];
      if (text !== undefined && text.trim() !== '') props[name] = text;
    }
    return { ...node, ...(node.props ? { props } : {}), ...(node.children ? { children: withTexts(node.children, texts, `${at}.children`) } : {}) };
  });
}

function useLanguageName() {
  const { locale } = useApp().prefs;
  return useMemo(() => {
    const names = new Intl.DisplayNames([locale], { type: 'language' });
    return (code: string) => names.of(code) ?? code;
  }, [locale]);
}

export function LanguagesPart({ project }: { project: Project }) {
  const { t } = useApp();
  const act = useAct();
  const nameOf = useLanguageName();
  const [adding, setAdding] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [open, setOpen] = useState<{ page: SitePage; language: string } | null>(null);
  const { default: base, others } = project.languages;
  const choices = LANGUAGE_CODES.filter((code) => code !== base && !others.includes(code)).sort((a, b) => nameOf(a).localeCompare(nameOf(b)));
  const add = async () => {
    if (!adding) return;
    const done = await act({
      tool: 'sites.languages.add',
      input: { projectId: project.id, language: adding, expectedVersion: project.version },
      done: () => t('sites.languages.added', { language: nameOf(adding) }),
      refresh: PROJECT_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done) {
      setAdding('');
      setError(null);
    }
  };
  return (
    <section className="flex max-w-3xl flex-col gap-4" data-testid="part-languages-view">
      <h2 className="text-title-sm text-text">{t('sites.languages.title')}</h2>
      {error ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
      <Card>
        <div className="flex flex-col gap-3 p-3">
          <ul className="flex flex-wrap gap-1.5" data-testid="language-list">
            <li>
              <Badge tone="accent">{t('sites.languages.default', { language: nameOf(base) })}</Badge>
            </li>
            {others.map((code) => (
              <li key={code}>
                <Badge>{nameOf(code)}</Badge>
              </li>
            ))}
          </ul>
          <div className="flex flex-wrap items-center gap-2">
            <Select value={adding} onValueChange={setAdding}>
              <SelectTrigger className="w-56" aria-label={t('sites.languages.add')} data-testid="language-choose">
                <SelectValue placeholder={t('sites.languages.choose')} />
              </SelectTrigger>
              <SelectContent>
                {choices.map((code) => (
                  <SelectItem key={code} value={code}>
                    {nameOf(code)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button disabled={!adding} onClick={() => void add()} data-testid="language-add">
              <Icon icon={Plus} size="sm" />
              {t('sites.languages.add')}
            </Button>
          </div>
        </div>
      </Card>
      {others.map((code) => (
        <Card key={code} title={nameOf(code)} data-testid={`language-${code}`}>
          <ul className="flex flex-col divide-y divide-border">
            {project.pages.map((page) => (
              <li key={page.id} className="flex flex-wrap items-center gap-2 px-3 py-2" data-testid="translation-row">
                <span className="min-w-0 flex-1 basis-40 truncate text-body text-text">{page.name}</span>
                {page.translated.includes(code) ? <Badge tone="success">{t('sites.languages.translated')}</Badge> : null}
                <Button size="sm" onClick={() => setOpen({ page, language: code })} data-testid="translate-page">
                  {t('sites.languages.translate')}
                </Button>
              </li>
            ))}
          </ul>
        </Card>
      ))}
      <Sheet open={open !== null} onOpenChange={(next) => (next ? null : setOpen(null))}>
        <SheetContent title={open ? t('sites.languages.translating', { page: open.page.name, language: nameOf(open.language) }) : ''} closeLabel={t('shell.close')} className="w-full overflow-y-auto sm:w-120" data-testid="translate-sheet">
          {open ? <Translation key={`${open.page.id}-${open.language}`} project={project} page={open.page} language={open.language} onDone={() => setOpen(null)} /> : null}
        </SheetContent>
      </Sheet>
    </section>
  );
}

function Translation({ project, page, language, onDone }: { project: Project; page: SitePage; language: string; onDone: () => void }) {
  const { t } = useApp();
  const pagePath = `pages/${page.id}.json`;
  const contentPath = `content/${language}/${page.id}.json`;
  const read = useToolQuery('sites.files.read', { projectId: project.id, paths: page.translated.includes(language) ? [pagePath, contentPath] : [pagePath] });
  if (read.error && !read.data) return <ReadNotice title={t('sites.list.readError')} error={read.error} />;
  if (!read.data) return <Skeleton className="h-40 w-full" />;
  const parse = <T,>(path: string, fallback: T): T => {
    try {
      const content = read.data?.files.find((f) => f.path === path)?.content;
      return content === undefined ? fallback : (JSON.parse(content) as T);
    } catch {
      return fallback;
    }
  };
  const body = parse<{ body: SiteNode[] }>(pagePath, { body: [] }).body;
  const saved = parse<{ texts?: Record<string, string> }>(contentPath, {}).texts ?? {};
  return <TranslationForm project={project} page={page} language={language} body={body} saved={saved} onDone={onDone} />;
}

function TranslationForm({ project, page, language, body, saved, onDone }: { project: Project; page: SitePage; language: string; body: SiteNode[]; saved: Record<string, string>; onDone: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const texts = textsOf(body);
  const [values, setValues] = useState<Record<string, string>>(saved);
  const [error, setError] = useState<ToolCallError | null>(null);
  const save = async () => {
    const done = await act({
      tool: 'sites.pages.update',
      input: { projectId: project.id, pageId: page.id, language, document: { format: 1, kind: 'web', body: withTexts(body, values) }, expectedVersion: project.version },
      done: () => t('sites.languages.saved', { page: page.name }),
      refresh: [...PROJECT_READS, 'sites.files.read'],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done) onDone();
  };
  return (
    <form
      className="flex flex-col gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
      data-testid="translate-form"
    >
      {error ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
      {texts.length === 0 ? <p className="text-body text-text-muted">{t('sites.languages.noText')}</p> : null}
      {texts.map(([path, text]) => {
        const long = text.length > 80 || path.endsWith('.html');
        const id = `tr-${path}`;
        return (
          <div key={path} className="flex flex-col gap-1 py-1">
            <label htmlFor={id} className="text-small text-text-muted">
              {text.length > 160 ? `${text.slice(0, 160)}…` : text}
            </label>
            {long ? (
              <Textarea id={id} rows={3} value={values[path] ?? ''} onChange={(e) => setValues({ ...values, [path]: e.target.value })} data-testid="translation-text" />
            ) : (
              <Input id={id} value={values[path] ?? ''} onChange={(e) => setValues({ ...values, [path]: e.target.value })} data-testid="translation-text" />
            )}
          </div>
        );
      })}
      <div className="flex justify-end gap-2 pt-2">
        <Button variant="ghost" onClick={onDone}>
          {t('records.cancel')}
        </Button>
        <Button type="submit" variant="primary" disabled={texts.length === 0} data-testid="translation-save">
          {t('records.save')}
        </Button>
      </div>
    </form>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { figuresKept } from '@mados/shared/text-direction';
import { cn } from '@mados/ui';
import { Fragment, type ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import { fillableOf, roleColour, safeHref, textOf, type Fillable, type ProseNode } from './prose.ts';

const DATA_IMAGE = /^data:image\/(png|jpeg|gif|webp);base64,/i;

export const DOCUMENT_TEXT =
  'text-body text-text [&_h1]:mb-3 [&_h1]:text-title-lg [&_h2]:mb-2 [&_h2]:mt-5 [&_h2]:text-title-md [&_h3]:mb-2 [&_h3]:mt-4 [&_h3]:text-title-sm [&_p]:my-2 [&_li]:ms-5 [&_ol]:list-decimal [&_ul]:list-disc [&_blockquote]:border-s-2 [&_blockquote]:border-border-strong [&_blockquote]:ps-3 [&_blockquote]:text-text-secondary [&_a]:text-text-accent [&_a]:underline [&_hr]:my-4 [&_hr]:border-border';

function Inline({ nodes, field }: { nodes: readonly ProseNode[] | undefined; field: (f: Fillable) => ReactNode }) {
  const { dir } = useApp();
  return (
    <>
      {(nodes ?? []).map((n, i) => {
        if (n.type === 'hardBreak') return <br key={i} />;
        if (n.type === 'fillable') return <Fragment key={i}>{field(fillableOf(n.attrs ?? {}))}</Fragment>;
        if (n.type !== 'text' || typeof n.text !== 'string') return null;
        let out: ReactNode = figuresKept(n.text, dir === 'rtl');
        for (const m of n.marks ?? []) {
          if (m.type === 'bold') out = <strong>{out}</strong>;
          else if (m.type === 'italic') out = <em>{out}</em>;
          else if (m.type === 'underline') out = <u>{out}</u>;
          else if (m.type === 'strike') out = <s>{out}</s>;
          else if (m.type === 'link') {
            const href = safeHref(m.attrs?.['href']);
            if (href) out = <a href={href} target="_blank" rel="noopener noreferrer nofollow">{out}</a>;
          }
        }
        return <Fragment key={i}>{out}</Fragment>;
      })}
    </>
  );
}

const ALIGN: Readonly<Record<string, string>> = { center: 'text-center', right: 'text-end', justify: 'text-justify' };

function Blocks({ nodes, field, lines, totals }: { nodes: readonly ProseNode[] | undefined; field: (f: Fillable) => ReactNode; lines: ReactNode; totals: ReactNode }) {
  const { t } = useApp();
  return (
    <>
      {(nodes ?? []).map((n, i) => {
        const align = ALIGN[textOf(n.attrs?.['textAlign'])] ?? '';
        switch (n.type) {
          case 'paragraph':
            return (
              <p key={i} className={cn('min-h-6', align)}>
                <Inline nodes={n.content} field={field} />
              </p>
            );
          case 'heading': {
            const level = Number(n.attrs?.['level'] ?? 1);
            const Tag = level === 1 ? 'h1' : level === 2 ? 'h2' : 'h3';
            return (
              <Tag key={i} className={align}>
                <Inline nodes={n.content} field={field} />
              </Tag>
            );
          }
          case 'bulletList':
          case 'orderedList': {
            const List = n.type === 'bulletList' ? 'ul' : 'ol';
            return (
              <List key={i} className="my-2">
                {(n.content ?? []).map((item, j) => (
                  <li key={j}>
                    <Blocks nodes={item.content} field={field} lines={lines} totals={totals} />
                  </li>
                ))}
              </List>
            );
          }
          case 'blockquote':
            return (
              <blockquote key={i} className="my-3">
                <Blocks nodes={n.content} field={field} lines={lines} totals={totals} />
              </blockquote>
            );
          case 'table':
            return (
              <div key={i} className="my-3 overflow-x-auto">
                <table className="w-full border-collapse text-small">
                  <tbody>
                    {(n.content ?? []).map((row, r) => (
                      <tr key={r}>
                        {(row.content ?? []).map((cell, c) => {
                          const Cell = cell.type === 'tableHeader' ? 'th' : 'td';
                          const colSpan = Number(cell.attrs?.['colspan'] ?? 1) || 1;
                          const rowSpan = Number(cell.attrs?.['rowspan'] ?? 1) || 1;
                          return (
                            <Cell key={c} colSpan={colSpan} rowSpan={rowSpan} className={cn('border border-border-strong p-2 align-top text-start', cell.type === 'tableHeader' && 'bg-chip font-medium')}>
                              <Blocks nodes={cell.content} field={field} lines={lines} totals={totals} />
                            </Cell>
                          );
                        })}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            );
          case 'image': {
            const src = textOf(n.attrs?.['src']);
            if (!DATA_IMAGE.test(src)) return null;
            return <img key={i} src={src} alt={typeof n.attrs?.['alt'] === 'string' ? n.attrs['alt'] : ''} className="my-3 h-auto max-w-full" />;
          }
          case 'horizontalRule':
            return <hr key={i} />;
          case 'pageBreak':
            return <div key={i} className="my-6 border-t border-dashed border-border" aria-label={t('money.docEditor.pageBreak')} role="separator" />;
          case 'lineItems':
            return <Fragment key={i}>{lines}</Fragment>;
          case 'totals':
            return <Fragment key={i}>{totals}</Fragment>;
          default:
            return null;
        }
      })}
    </>
  );
}

export function ProseView({ doc, field, lines, totals }: { doc: unknown; field: (f: Fillable) => ReactNode; lines: ReactNode; totals: ReactNode }) {
  const content = typeof doc === 'object' && doc !== null && Array.isArray((doc as ProseNode).content) ? (doc as ProseNode).content : [];
  return (
    <div className={DOCUMENT_TEXT} data-testid="document-content">
      <Blocks nodes={content} field={field} lines={lines} totals={totals} />
    </div>
  );
}

export function RoleChip({ roles, role }: { roles: readonly string[]; role: string }) {
  return (
    <span className={cn('inline-flex min-w-0 max-w-full items-center rounded-full px-2 py-0.5 text-small-medium', roleColour(roles, role))} data-testid="role-chip">
      <span className="truncate">{role}</span>
    </span>
  );
}

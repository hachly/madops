// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useAllowed } from '../../api/boot.ts';
import type { Translate } from '../../i18n/translator.ts';
import type { CustomField } from '../types.ts';

export const LINKED_FOLDER = 'linked';

export const isLinkedKey = (key: string): boolean => key.startsWith('linked.');

interface LinkLabel {
  id: string;
  name: string;
  otherName: string;
  fromKind: string;
  toKind: string;
}

function field(kind: string, via: string, name: string, of = 'name'): CustomField {
  return { id: of === 'name' ? `linked:${via}` : `linked:${via}:${of}`, key: `linked.${via}.${of}`, kind, name, type: 'multiple-choice', folderId: LINKED_FOLDER, required: false, options: [], formula: null, condition: null };
}

export const useReadsContacts = (): boolean => useAllowed(['contacts.list']).allowed?.has('contacts.list') ?? true;

function contactFields(t: Translate, kind: string, readsContacts: boolean): CustomField[] {
  if (kind !== 'opportunity') return [];
  return (readsContacts ? (['name', 'email', 'phone', 'tags'] as const) : (['name'] as const)).map((of) => field(kind, 'contact', t(`records.linked.contact.${of}`), of));
}

export function linkedFields(t: Translate, kind: string, labels: readonly LinkLabel[], readsContacts: boolean): CustomField[] {
  if (kind === 'company') return [];
  const contact = contactFields(t, kind, readsContacts);
  const out = [field(kind, 'primary-company', t('records.linked.primaryCompany')), field(kind, 'company', t('records.linked.anyCompany'))];
  const seen = new Set(['company', 'primary-company']);
  for (const label of labels) {
    const roles: string[] = [];
    if (label.fromKind === kind && label.toKind === 'company') roles.push(label.otherName);
    if (label.toKind === kind && label.fromKind === 'company') roles.push(label.name);
    for (const role of roles) {
      const via = role.toLowerCase();
      if (seen.has(via) || via.includes('.') || via.trim() === '') continue;
      seen.add(via);
      out.push(field(kind, via, t('records.linked.role', { role })));
    }
  }
  return [...contact, ...out];
}

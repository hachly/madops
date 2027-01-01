// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { CommandItem } from '@mados/ui';
import { Briefcase, Building, CircleDot, FileText, ListChecks, Package, Target, TicketCheck, User, type LucideIcon } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useOptionalApi } from '../api/api-context.tsx';
import { isEmailShaped } from '@mados/shared';

export interface RecordHit {
  kind: string;
  id: string;
  name: string;
  snippet: string | null;
  about: string | null;
}

export const kindIcons: Record<string, LucideIcon> = {
  contact: User,
  company: Building,
  opportunity: Target,
  task: ListChecks,
  project: Briefcase,
  note: FileText,
  product: Package,
  ticket: TicketCheck,
};

export const iconOfKind = (kind: string): LucideIcon => kindIcons[kind] ?? CircleDot;

const PHONE = /^\+?[\d\s().-]{7,}$/;

export function useRecordSearch(query: string): { hits: RecordHit[]; searching: boolean } {
  const api = useOptionalApi();
  const [hits, setHits] = useState<RecordHit[]>([]);
  const [searching, setSearching] = useState(false);
  const latest = useRef(0);
  const previous = useRef('');

  useEffect(() => {
    const q = query.trim();
    const delayMs = Math.abs(query.length - previous.current.length) > 1 ? 0 : q.length <= 1 ? 150 : 110;
    previous.current = query;
    const ask = ++latest.current;
    if (!api || q.length === 0) {
      setHits(hits => hits.length ? [] : hits);
      setSearching(false);
      return;
    }
    setSearching(true);
    const timer = window.setTimeout(() => {
      const exact = isEmailShaped(q) ? { email: q } : PHONE.test(q) ? { phone: q.replace(/[\s().-]/g, '') } : null;
      const searches: Promise<RecordHit[]>[] = [
        api.call('search.query', { q }).then(
          (out) => out.hits,
          () => [],
        ),
      ];
      if (exact) {
        searches.push(
          api.call('records.search', { kind: 'contact', equals: exact, limit: 5 }).then(
            (out) => out.records.map((r) => ({ kind: r.kind, id: r.id, name: r.name, snippet: null, about: null })),
            () => [],
          ),
        );
      }
      void Promise.all(searches).then((found) => {
        if (ask !== latest.current) return;
        const seen = new Set<string>();
        const told = found[0] ?? [];
        const merged = [...(found[1] ?? []).map((hit) => told.find((t) => t.id === hit.id) ?? hit), ...told].filter((hit) => (seen.has(hit.id) ? false : (seen.add(hit.id), true)));
        setHits(merged.slice(0, 20));
        setSearching(false);
      });
    }, delayMs);
    return () => window.clearTimeout(timer);
  }, [api, query]);

  return { hits, searching };
}

export interface ShellCommand extends CommandItem {
  run: () => void;
}

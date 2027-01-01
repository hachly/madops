// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useEffect, useState, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { linkTools } from '../api/shell-tools.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { IfMay } from '../shared/may.tsx';

type Objects = ToolOutput<'custom-objects.list'>['objects'];
interface Known {
  objects: Objects;
  here: Objects[number] | null;
}
const NONE: Known = { objects: [], here: null };

function ObjectsProbe({ path, search, onResult }: { path: string; search: string; onResult: (known: Known) => void }) {
  const objects = useToolQuery('custom-objects.list', {}).data?.objects;
  const [module, recordId] = path.split('/');
  const record = useToolQuery('custom-objects.records.get', module === 'objects' && recordId ? { id: recordId } : null).data;
  const key = new URLSearchParams(search).get('object');
  const here = module !== 'objects' ? null : ((recordId ? objects?.find((o) => o.id === record?.objectId) : (objects?.find((o) => o.key === key) ?? objects?.[0])) ?? null);
  useEffect(() => {
    onResult(objects ? { objects, here } : NONE);
    return () => onResult(NONE);
  }, [objects, here, onResult]);
  return null;
}

export function useCustomObjects(path = '', search = ''): Known & { probe: ReactNode } {
  const [known, setKnown] = useState<Known>(NONE);
  return { ...known, probe: <IfMay tool={linkTools.objects}><ObjectsProbe path={path} search={search} onResult={setKnown} /></IfMay> };
}

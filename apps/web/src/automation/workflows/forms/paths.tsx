// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Label } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useApp } from '../../../app-context.tsx';
import { addPath, isDefaultPath } from '../graph.ts';
import type { Branch, Step } from '../types.ts';
import { branchWords } from '../summaries.ts';
import { fromLines } from './fields.tsx';

export function BranchList({ step, onChange, onRemove, readOnly }: { step: Step; onChange: (step: Step, soon?: boolean) => void; onRemove: (id: string) => void; readOnly: boolean }) {
  const { t } = useApp();
  const branches = step.branches ?? [];
  const set = (id: string, change: Partial<Branch>, soon = true) => onChange({ ...step, branches: branches.map((b) => (b.id === id ? { ...b, ...change } : b)) }, soon);
  const add = () => onChange(addPath(step));
  return (
    <div className="flex flex-col gap-3" data-testid="branch-list">
      <Label>{t('automation.panel.branches')}</Label>
      {branches.map((branch, i) => {
        const isDefault = isDefaultPath(step, i);
        return (
          <div key={branch.id} className="flex flex-col gap-2 rounded-md border border-border p-2">
            <div className="flex items-center gap-2">
              <Input aria-label={t('automation.panel.branchName')} value={branch.name ?? ''} placeholder={branchWords({ ...step, branches: branches.map((b) => ({ ...b, name: '' })) }, branch.id, t)} readOnly={readOnly} onChange={(e) => set(branch.id, { name: e.target.value })} />
              {step.kind === 'split' ? (
                <Input type="number" className="w-20" aria-label={t('automation.panel.percent')} value={branch.percent ?? 0} readOnly={readOnly} onChange={(e) => set(branch.id, { percent: Number(e.target.value) })} />
              ) : null}
              {!isDefault && branches.length > 1 && !readOnly ? (
                <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.removeBranch')} onClick={() => onRemove(branch.id)}>
                  <Icon icon={Trash2} size="sm" />
                </Button>
              ) : null}
            </div>
            {step.kind === 'router' && !isDefault ? (
              <Input aria-label={t('automation.panel.routerValues')} value={(branch.values ?? []).join(', ')} readOnly={readOnly} onChange={(e) => set(branch.id, { values: fromLines(e.target.value) })} />
            ) : null}
          </div>
        );
      })}
      {!readOnly ? (
        <Button size="sm" variant="secondary" onClick={add} className="self-start">
          <Icon icon={Plus} size="sm" />
          {t('automation.panel.addBranch')}
        </Button>
      ) : null}
    </div>
  );
}

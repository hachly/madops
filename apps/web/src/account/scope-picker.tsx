// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Checkbox } from '@mados/ui';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { featureLabel } from '../shell/features.ts';

export function useRightsWords() {
  const { t } = useApp();
  const module = (id: string) => t(featureLabel(id)) || id.charAt(0).toUpperCase() + id.slice(1).replace(/-/g, ' ');
  const action = (id: string) => t(`team.action.${id}` as MessageKey) || id;
  return { module, action };
}

export function ScopePicker({ label, value, onChange, error, testId }: { label: string; value: readonly string[]; onChange: (scopes: string[]) => void; error: string | null; testId: string }) {
  const words = useRightsWords();
  const roles = useToolQuery('roles.list', {});
  const all = roles.data?.roles.find((r) => r.builtIn === 'owner')?.rights ?? {};
  const toggle = (scope: string, on: boolean) => onChange(on ? [...value, scope] : value.filter((s) => s !== scope));
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="pb-1 text-small-medium text-text-secondary">{label}</legend>
      <div className="flex max-h-64 flex-col gap-3 overflow-y-auto rounded-md border border-border p-3" data-testid={testId}>
        {Object.entries(all).map(([module, actions]) => (
          <div key={module} className="flex flex-col gap-1">
            <p className="text-small-medium text-text-secondary">{words.module(module)}</p>
            <div className="flex flex-wrap gap-x-4 gap-y-1">
              {actions.map((action) => {
                const scope = `${module}.${action}`;
                return (
                  <label key={scope} className="flex items-center gap-2 text-body text-text">
                    <Checkbox checked={value.includes(scope)} onCheckedChange={(on) => toggle(scope, on === true)} data-scope={scope} />
                    {words.action(action)}
                  </label>
                );
              })}
            </div>
          </div>
        ))}
      </div>
      {error ? <p className="text-small text-danger">{error}</p> : null}
    </fieldset>
  );
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ReactNode } from 'react';
import { useOptionalApi, useSession } from '../api/api-context.tsx';
import { isSingleBusiness } from '../api/session.ts';
import { mayShow, useMay } from '../shared/may.tsx';
import { commandOpens, commandTools } from '../shell/menu-pages.ts';
import { useSwitchedOff } from '../shell/parked.tsx';
import { AccountScope } from '../shell/scope.tsx';
import { areaCommands, atAccount, clientSettingsSections, settingsSections, settingsToolsAtAccount, settingsToolsHere } from './index.ts';
import type { AreaCommand, SettingsSection } from './types.ts';

export function useShownSections(): { shown: readonly SettingsSection[]; sections: readonly SettingsSection[]; probe: ReactNode } {
  const api = useOptionalApi();
  const single = isSingleBusiness(useSession().session);
  const here = useMay(settingsToolsHere);
  const account = useMay(settingsToolsAtAccount, { failedIsNone: true });
  const sections = single ? settingsSections : clientSettingsSections;
  const shown = sections.filter((s) => {
    if (single ? s.agencyOnly : s.singleOnly) return false;
    if (!single && s.group === 'agency') return false;
    return !api || mayShow(atAccount(s) ? account.may : here.may, s.tool);
  });
  return {
    shown,
    sections,
    probe: api ? (
      <>
        {here.probe}
        <AccountScope>{account.probe}</AccountScope>
      </>
    ) : null,
  };
}

const toolsHere = [...new Set(areaCommands.flatMap(commandTools))];
const commandToolsAtAccount = [...new Set(areaCommands.flatMap((c) => (c.atAccount === undefined ? [] : [c.atAccount])))].sort();

export function useShownCommands(commands: readonly AreaCommand[] = areaCommands): { shown: readonly AreaCommand[]; probe: ReactNode } {
  const api = useOptionalApi();
  const single = isSingleBusiness(useSession().session);
  const account = useMay(commandToolsAtAccount, { failedIsNone: true });
  const here = useMay(toolsHere, { failedIsNone: true });
  const switchedOff = useSwitchedOff();
  const shown = commands.filter((c) => switchedOff(c.path) === null && (!api || (c.tool === undefined && here.may === undefined) || commandOpens(c, (tool) => mayShow(here.may, tool))) && (c.atAccount === undefined || (!single && (!api || mayShow(account.may, c.atAccount)))));
  const probe = api ? (
    <>
      {commands.some((c) => commandTools(c).length > 0) ? here.probe : null}
      {commands.some((c) => c.atAccount !== undefined) ? <AccountScope>{account.probe}</AccountScope> : null}
    </>
  ) : null;
  return { shown, probe };
}

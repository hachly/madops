// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LucideIcon } from 'lucide-react';
import type { ComponentType } from 'react';
import type { ToolName } from '../api/tools.generated.ts';
import type { MessageKey } from '../i18n/translator.ts';

export const SETTINGS_GROUPS = ['you', 'business', 'records', 'messaging', 'payments', 'integrations', 'agency'] as const;
export type SettingsGroup = (typeof SETTINGS_GROUPS)[number];

export const settingsSectionText = (id: string) =>
  ({ name: `settings.section.${id}`, keywords: `settings.section.${id}.keywords` }) as Record<'name' | 'keywords', MessageKey>;

export interface SettingsSection {
  id: string;
  group: SettingsGroup;
  icon: LucideIcon;
  agencyOnly?: true;
  singleOnly?: true;
  needsApi: boolean;
  tool: ToolName;
  component: ComponentType;
  home?: string;
  homeTab?: string;
}

export interface AreaCommand {
  id: string;
  path: string;
  label: MessageKey;
  keywords: MessageKey;
  icon: LucideIcon;
  under?: string;
  tabOf?: string;
  searchOnly?: true;
  covers?: readonly string[];
  tool?: ToolName;
  reads?: readonly ToolName[];
  atAccount?: ToolName;
}

export interface Area {
  settings: readonly SettingsSection[];
  commands: readonly AreaCommand[];
  shell?: readonly ComponentType[];
  recordSide?: readonly RecordSidePart[];
}

export interface RecordSidePart {
  kinds: readonly string[];
  component: ComponentType<{ recordId: string; subAccountId: string }>;
}

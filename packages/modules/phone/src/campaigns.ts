// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export type MonthTier = 'standard' | 'low-volume' | 'sole-proprietor' | 'charity' | 'emergency' | 'agents-franchises';

export type UseCaseReview = 'post-approval' | 'non-profit' | null;

interface UseCase {
  kind: 'standard' | 'special';
  month: Exclude<MonthTier, 'sole-proprietor'>;
  review: UseCaseReview;
}

export const USE_CASES = {
  'appointment-reminders': { kind: 'standard', month: 'standard', review: null },
  'customer-care': { kind: 'standard', month: 'standard', review: null },
  marketing: { kind: 'standard', month: 'standard', review: null },
  notifications: { kind: 'standard', month: 'standard', review: null },
  'delivery-notifications': { kind: 'standard', month: 'standard', review: null },
  'two-factor': { kind: 'standard', month: 'standard', review: null },
  'security-alerts': { kind: 'standard', month: 'standard', review: null },
  'fraud-alerts': { kind: 'standard', month: 'standard', review: null },
  'higher-education': { kind: 'standard', month: 'standard', review: null },
  'polling-voting': { kind: 'standard', month: 'standard', review: null },
  'public-service-announcements': { kind: 'standard', month: 'standard', review: null },
  mixed: { kind: 'standard', month: 'standard', review: null },
  'low-volume-mixed': { kind: 'standard', month: 'low-volume', review: null },
  charity: { kind: 'special', month: 'charity', review: 'non-profit' },
  emergency: { kind: 'special', month: 'emergency', review: 'post-approval' },
  'k12-education': { kind: 'special', month: 'standard', review: 'post-approval' },
  proxy: { kind: 'special', month: 'standard', review: 'post-approval' },
  social: { kind: 'special', month: 'standard', review: 'post-approval' },
  'agents-franchises': { kind: 'special', month: 'agents-franchises', review: null },
} as const satisfies Record<string, UseCase>;

export type CampaignUseCase = keyof typeof USE_CASES;

const isUseCase = (value: string): value is CampaignUseCase => Object.hasOwn(USE_CASES, value);

const brandKind = (type: string): 'sole-proprietor' | 'low-volume' | 'standard' => (type === 'sole-proprietor' ? 'sole-proprietor' : type === 'low-volume' ? 'low-volume' : 'standard');

export function campaignMonthTier(brandType: string, useCase: string): MonthTier {
  if (brandKind(brandType) === 'sole-proprietor') return 'sole-proprietor';
  return isUseCase(useCase) ? USE_CASES[useCase].month : 'standard';
}

export const campaignMonthItem = (brandType: string, useCase: string): string => `a2p.campaign.month.${campaignMonthTier(brandType, useCase)}`;

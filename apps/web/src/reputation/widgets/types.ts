// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { GalleryHorizontal, GalleryHorizontalEnd, LayoutDashboard, LayoutGrid, List, Quote, Zap, type LucideIcon } from 'lucide-react';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';

export type ReviewWidget = ToolOutput<'review-widgets.list'>['widgets'][number];
export type WidgetTemplate = ToolOutput<'review-widgets.templates.list'>['templates'][number];
export type Templates = ToolOutput<'review-widgets.templates.list'>;
export type Design = ReviewWidget['design'];
export type Layout = ReviewWidget['layout'];
export type Colors = Design['colors'];
export type ColorKey = keyof Colors;
export type PreviewInput = ToolInput<'review-widgets.preview'>;

export const LAYOUTS: readonly Layout[] = ['list', 'grid', 'masonry', 'carousel', 'slider', 'badge', 'classic'];
export const LAYOUT_ICONS: Record<Layout, LucideIcon> = { list: List, grid: LayoutGrid, masonry: LayoutDashboard, carousel: GalleryHorizontal, slider: GalleryHorizontalEnd, badge: Zap, classic: Quote };
export const COLOR_KEYS: readonly ColorKey[] = ['widgetPrimary', 'widgetSecondary', 'widgetBackground', 'reviewPrimary', 'reviewSecondary', 'reviewBackground', 'star', 'border', 'aiSummary', 'button', 'buttonText', 'avatarBackground', 'avatarText'];
export const FONTS: readonly Design['font'][] = ['system', 'page', 'sans', 'serif', 'rounded', 'mono'];
export const HEX = /^#[0-9a-f]{6}$/i;
export const WIDGET_READS = ['review-widgets.list', 'review-widgets.get', 'review-widgets.preview'];

export interface Draft {
  id: string | null;
  name: string;
  isDefault: boolean;
  status: 'draft' | 'published';
  sourceIds: string[];
  handReviews: boolean;
  videos: boolean;
  minRating: number;
  maxReviews: number;
  layout: Layout;
  aiSummary: boolean;
  design: Design;
}

export function draftOfWidget(w: ReviewWidget): Draft {
  return { id: w.id, name: w.name, isDefault: w.isDefault, status: w.status, sourceIds: w.sourceIds, handReviews: w.handReviews, videos: w.videos, minRating: w.minRating, maxReviews: w.maxReviews, layout: w.layout, aiSummary: w.aiSummary, design: w.design };
}

export function draftOfTemplate(t: WidgetTemplate, sourceIds: string[], name: string, isDefault: boolean): Draft {
  return { id: null, name, isDefault, status: 'draft', sourceIds, handReviews: true, videos: true, minRating: 4, maxReviews: 10, layout: t.layout, aiSummary: false, design: t.design };
}

export function webLink(value: string | null): string | null {
  if (value === null || value.trim() === '') return null;
  try {
    const url = new URL(value.trim());
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
  } catch {
    return null;
  }
}

export function colorsOf(design: Design, themes: Templates['themes'] | undefined): Colors {
  if (design.theme === 'custom' || themes === undefined) return design.colors;
  return themes[design.theme];
}

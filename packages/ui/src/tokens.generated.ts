// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

// Generated from design/tokens.json by `pnpm --filter @mados/ui tokens`. Do not edit.

export const colours = {
  "light": {
    "bg": "#f1f1f1",
    "surface": "#ffffff",
    "surface-subtle": "#fcfcfc",
    "glass": "#ffffffe0",
    "glass-edge": "#ffffffb3",
    "glass-pane": "#fffffff5",
    "sidebar": "#f1f1f1",
    "sidebar-selected": "#ffffff",
    "sidebar-selected-text": "#333333",
    "sidebar-control": "#e7e7e7",
    "sidebar-mark": "#333333",
    "hover": "#f5f5f5",
    "selected": "#f7f9ff",
    "chip": "#f1f1f1",
    "kbd": "#f1f1f1",
    "border": "#ebebeb",
    "border-strong": "#d6d6d6",
    "border-control": "#767676",
    "text": "#333333",
    "text-secondary": "#666666",
    "text-muted": "#626262",
    "text-placeholder": "#626262",
    "text-accent": "#004eeb",
    "accent": "#155eef",
    "accent-text": "#ffffff",
    "accent-soft": "#eff4ff",
    "accent-border": "#b2ccff",
    "primary": "var(--accent)",
    "primary-text": "var(--accent-text)",
    "shadow": "#1018281a",
    "kbd-on-accent-border": "#ffffff73",
    "danger": "#b42318",
    "danger-soft": "#fef3f2",
    "warning": "#b54708",
    "warning-soft": "#fffaeb",
    "success": "#027a48",
    "success-soft": "#ecfdf3",
    "focus": "var(--text-accent)",
    "focus-ring": "#d1e0ff",
    "steel-accent": "#4f6390",
    "steel-accent-text": "#ffffff",
    "steel-accent-soft": "#eef2f8",
    "steel-accent-border": "#b9c6de",
    "steel-primary": "#1c2230",
    "steel-primary-text": "#ffffff",
    "steel-text-accent": "#445683",
    "steel-focus-ring": "#dbe3f0",
    "bubble-in": "#f1f1f1",
    "bubble-out": "#e9effd",
    "bubble-out-text": "#1f2937",
    "chart-1": "#2f5bea",
    "chart-2": "#007a99",
    "chart-3": "#b25e09",
    "chart-4": "#8e3b8e",
    "chart-5": "#2f7d4f",
    "bubble-ai": "var(--accent-soft)",
    "avatar-1-bg": "#e3ebfd",
    "avatar-1-text": "#1e3f94",
    "avatar-2-bg": "#e1f1e7",
    "avatar-2-text": "#1b5a37",
    "avatar-3-bg": "#fbe9d9",
    "avatar-3-text": "#8a3f0c",
    "avatar-4-bg": "#dff0f3",
    "avatar-4-text": "#155563",
    "avatar-5-bg": "#f6e5ec",
    "avatar-5-text": "#86264b",
    "avatar-6-bg": "#efece1",
    "avatar-6-text": "#59481b"
  },
  "dark": {
    "bg": "#141414",
    "surface": "#171717",
    "surface-subtle": "#1b1b1b",
    "glass": "#1d1d1deb",
    "glass-edge": "#ffffff12",
    "glass-pane": "#1d1d1df7",
    "sidebar": "#141414",
    "sidebar-selected": "#222222",
    "sidebar-selected-text": "#ededed",
    "sidebar-control": "#1f1f1f",
    "sidebar-mark": "#ededed",
    "hover": "#1d1d1d",
    "selected": "#1b2030",
    "chip": "#222222",
    "kbd": "#222222",
    "border": "#262626",
    "border-strong": "#484848",
    "border-control": "#7a7a7a",
    "text": "#ebebeb",
    "text-secondary": "#b3b3b3",
    "text-muted": "#9a9a9a",
    "text-placeholder": "#9a9a9a",
    "text-accent": "#84adff",
    "accent": "#155eef",
    "accent-text": "#ffffff",
    "accent-soft": "#121b33",
    "accent-border": "#24396e",
    "primary": "var(--accent)",
    "primary-text": "var(--accent-text)",
    "shadow": "#00000066",
    "kbd-on-accent-border": "#ffffff73",
    "danger": "#ff8a7a",
    "danger-soft": "#331a17",
    "warning": "#f0c99a",
    "warning-soft": "#3b2c1a",
    "success": "#9fdcc6",
    "success-soft": "#1f3a33",
    "focus": "var(--text-accent)",
    "focus-ring": "#1d2d57",
    "steel-accent": "#9db0d3",
    "steel-accent-text": "#0e0f11",
    "steel-accent-soft": "#1b2130",
    "steel-accent-border": "#3d4a60",
    "steel-primary": "#e8edf6",
    "steel-primary-text": "#0e0f11",
    "steel-text-accent": "#b4c4e0",
    "steel-focus-ring": "#2b3447",
    "bubble-in": "#222222",
    "bubble-out": "#1f2940",
    "bubble-out-text": "#ebebeb",
    "chart-1": "#5b7ff0",
    "chart-2": "#14a396",
    "chart-3": "#d07a1a",
    "chart-4": "#b467c8",
    "chart-5": "#3a9a5a",
    "bubble-ai": "var(--accent-soft)",
    "avatar-1-bg": "#23314a",
    "avatar-1-text": "#b6c8ee",
    "avatar-2-bg": "#1f3a33",
    "avatar-2-text": "#9fdcc6",
    "avatar-3-bg": "#3b2c1a",
    "avatar-3-text": "#f0c99a",
    "avatar-4-bg": "#3a2230",
    "avatar-4-text": "#f0b2cc",
    "avatar-5-bg": "#2b2f36",
    "avatar-5-text": "#c9ced6",
    "avatar-6-bg": "#33301a",
    "avatar-6-text": "#e6dc9c"
  }
} as const;

export const colourNames = [
  "bg",
  "surface",
  "surface-subtle",
  "glass",
  "glass-edge",
  "glass-pane",
  "sidebar",
  "sidebar-selected",
  "sidebar-selected-text",
  "sidebar-control",
  "sidebar-mark",
  "hover",
  "selected",
  "chip",
  "kbd",
  "border",
  "border-strong",
  "border-control",
  "text",
  "text-secondary",
  "text-muted",
  "text-placeholder",
  "text-accent",
  "accent",
  "accent-text",
  "accent-soft",
  "accent-border",
  "primary",
  "primary-text",
  "shadow",
  "kbd-on-accent-border",
  "danger",
  "danger-soft",
  "warning",
  "warning-soft",
  "success",
  "success-soft",
  "focus",
  "focus-ring",
  "steel-accent",
  "steel-accent-text",
  "steel-accent-soft",
  "steel-accent-border",
  "steel-primary",
  "steel-primary-text",
  "steel-text-accent",
  "steel-focus-ring",
  "bubble-in",
  "bubble-out",
  "bubble-out-text",
  "chart-1",
  "chart-2",
  "chart-3",
  "chart-4",
  "chart-5",
  "bubble-ai",
  "avatar-1-bg",
  "avatar-1-text",
  "avatar-2-bg",
  "avatar-2-text",
  "avatar-3-bg",
  "avatar-3-text",
  "avatar-4-bg",
  "avatar-4-text",
  "avatar-5-bg",
  "avatar-5-text",
  "avatar-6-bg",
  "avatar-6-text"
] as const;

export const typeStyleNames = [
  "display",
  "display-sm",
  "title-xl",
  "title-lg",
  "title-md",
  "title-sm",
  "product-name",
  "heading",
  "body",
  "body-medium",
  "body-strong",
  "message",
  "control",
  "control-sm",
  "small",
  "small-medium",
  "table-head",
  "caption",
  "caption-medium",
  "tag",
  "micro",
  "overline",
  "figure",
  "mono-day",
  "mono-money",
  "mono",
  "mono-meta",
  "mono-small",
  "mono-kbd",
  "mono-badge",
  "mono-tag"
] as const;

export const monoTypeStyleNames = [
  "mono-day",
  "mono-money",
  "mono",
  "mono-meta",
  "mono-small",
  "mono-kbd",
  "mono-badge",
  "mono-tag"
] as const;

export const spacingNames = [
  "control",
  "control-sm",
  "control-lg",
  "table-header",
  "card-header",
  "section-header",
  "top-bar",
  "module-header",
  "pane-header",
  "sidebar",
  "sidebar-collapsed",
  "checkbox",
  "badge",
  "tag",
  "date-box",
  "progress",
  "dot",
  "icon-xs",
  "icon-sm",
  "icon-md",
  "icon-lg",
  "avatar-18",
  "avatar-22",
  "avatar-28",
  "avatar-30",
  "avatar-32",
  "avatar-34",
  "avatar-44",
  "avatar-48",
  "row",
  "nav-item",
  "list-item-padding-y"
] as const;

export const radiusNames = [
  "2xs",
  "xs",
  "sm",
  "mark",
  "md",
  "lg",
  "xl",
  "full"
] as const;

export const shadowNames = [
  "xs",
  "card",
  "raised",
  "menu",
  "dialog",
  "top-bar",
  "focus",
  "selected-tab",
  "dot-cutout"
] as const;

export const density = {
  "compact": {
    "row-height": "32px",
    "nav-item-height": "28px",
    "list-item-padding-y": "9px"
  },
  "comfortable": {
    "row-height": "40px",
    "nav-item-height": "32px",
    "list-item-padding-y": "12px"
  }
} as const;

export const defaultDensity = "compact" as const;

export const coarse = {
  "control": "44px",
  "control-sm": "40px",
  "control-lg": "44px"
} as const;

export const coarseDensity = {
  "compact": {
    "row-height": "44px",
    "nav-item-height": "44px"
  },
  "comfortable": {
    "row-height": "44px",
    "nav-item-height": "44px"
  }
} as const;

export const brandTokens = [
  "accent",
  "accent-text"
] as const;

export const brandRules = [
  {
    "foreground": "accent-text",
    "background": "accent",
    "min": 4.5,
    "note": "Button labels"
  },
  {
    "foreground": "accent",
    "background": "surface",
    "min": 3,
    "note": "Checked boxes, bars and dots"
  },
  {
    "foreground": "accent",
    "background": "bg",
    "min": 3,
    "note": "Unread dots"
  },
  {
    "foreground": "accent",
    "background": "accent-soft",
    "min": 3,
    "note": "Checked boxes in selected rows"
  }
] as const;

export const avatarSlots = 6;

export const iconStroke = {
  "default": 1.8,
  "strong": 2
} as const;

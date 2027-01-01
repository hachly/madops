// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export { cn } from './cn.ts';
export { isApple, matchesShortcut, shortcutLabel, type KeyLike } from './keys.ts';
export { avatarSlot, initials } from './theme/avatar.ts';
export { brandStyleSheet, checkBrandColours, chosenAccent, contrastRatio, readableAccentText, themeAccent, type BrandColours, type BrandProblem, type BrandThemeColours, type Theme } from './theme/brand.ts';
export { colourNames, defaultDensity, density, typeStyleNames } from './tokens.generated.ts';

export { Button, buttonStyles, type ButtonProps } from './components/button.tsx';
export { AiComposer, ModelPicker, type AiComposerProps, type ComposerChip, type ComposerText, type ModelOption, type ModelPickerProps } from './components/ai.tsx';
export { appendWords, useDictation, type DictationState, type RecordedAudio } from './recorder.ts';
export { Avatar, Badge, badgeStyles, BrandLogo, BrandMark, Icon, Input, Kbd, Label, Mono, Separator, type AvatarProps, type BrandLogoProps, type BrandMarkProps, type IconProps } from './components/basics.tsx';
export { Checkbox, RowCheckbox, Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue, Switch } from './components/controls.tsx';
export {
  BulkBar,
  Card,
  FieldRow,
  FieldRowsStacked,
  Notice,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tag,
  tagColours,
  isTagColour,
  Textarea,
  Toast,
  type BulkBarProps,
  type CardProps,
  type FieldRowProps,
  type NoticeProps,
  type TableHeadProps,
  type TableRowProps,
  type TagColour,
  type TagProps,
  type ToastProps,
} from './components/data.tsx';
export { CommandMenu, type CommandItem, type CommandMenuProps } from './components/command.tsx';
export { Combobox, type ComboboxOption, type ComboboxProps } from './components/combobox.tsx';
export { MonthPicker, type MonthPickerProps } from './components/month-picker.tsx';
export { FileDrop, Stat, type FileDropProps, type StatProps } from './components/figures.tsx';
export { Stepper, Tabs, TabsContent, TabsList, TabsTrigger, type StepperProps } from './components/navigation.tsx';
export { fold, rankCommands, type Searchable } from './components/command-filter.ts';
export { ChoiceCards, EditorGroup, EditorPage, type ChoiceCardOption, type ChoiceCardsProps, type EditorGroupProps, type EditorPageProps, type EditorSection } from './components/editor.tsx';
export { ScopeDialog, type ScopeDialogProps, type ScopeOption } from './components/scope-dialog.tsx';
export { EmptyState, FramePages, FrameTitle, MenuCollapsed, NavGroup, NavItem, NavItemBody, PageHeader, type EmptyStateProps, type NavItemProps, type PageHeaderProps } from './components/layout.tsx';
export {
  Dialog,
  DialogClose,
  DialogContent,
  DialogTrigger,
  Menu,
  MenuContent,
  MenuGroup,
  MenuItem,
  MenuLabel,
  MenuSeparator,
  MenuTrigger,
  Popover,
  PopoverAnchor,
  PopoverContent,
  PopoverTrigger,
  Sheet,
  SheetContent,
  SheetTrigger,
  Tooltip,
  TooltipProvider,
  type DialogContentProps,
  type SheetContentProps,
} from './components/overlays.tsx';

export { Direction } from 'radix-ui';

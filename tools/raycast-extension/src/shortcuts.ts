// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Keyboard } from "@raycast/api";

const shifted = (key: Keyboard.KeyEquivalent): Keyboard.Shortcut => ({
  macOS: { modifiers: ["cmd", "shift"], key },
  Windows: { modifiers: ["ctrl", "shift"], key },
});

export const shortcuts = {
  copyEmail: Keyboard.Shortcut.Common.Copy,
  copyPhone: shifted("p"),
  copyLink: shifted("l"),
  addNote: shifted("n"),
  createTask: shifted("t"),
  createContact: Keyboard.Shortcut.Common.New,
  toggleDetails: shifted("d"),
  refresh: Keyboard.Shortcut.Common.Refresh,
};

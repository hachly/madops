// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { LaunchProps } from "@raycast/api";
import { NoteForm, type NoteValues } from "./components/note-form.tsx";
import { WithWorkspace } from "./components/workspace-view.tsx";

export default function Command({ draftValues }: LaunchProps<{ draftValues: NoteValues }>) {
  return <WithWorkspace>{(target) => <NoteForm target={target} draft={draftValues ?? null} />}</WithWorkspace>;
}

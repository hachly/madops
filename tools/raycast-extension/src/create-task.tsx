// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { LaunchProps } from "@raycast/api";
import { TaskForm, type TaskValues } from "./components/task-form.tsx";
import { WithWorkspace } from "./components/workspace-view.tsx";

export default function Command({ draftValues }: LaunchProps<{ draftValues: TaskValues }>) {
  return <WithWorkspace>{(target) => <TaskForm target={target} draft={draftValues ?? null} />}</WithWorkspace>;
}

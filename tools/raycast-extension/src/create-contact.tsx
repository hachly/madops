// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { LaunchProps } from "@raycast/api";
import { ContactForm, type ContactValues } from "./components/contact-form.tsx";
import { WithWorkspace } from "./components/workspace-view.tsx";

export default function Command({ draftValues }: LaunchProps<{ draftValues: ContactValues }>) {
  return <WithWorkspace>{(target) => <ContactForm target={target} draft={draftValues ?? null} />}</WithWorkspace>;
}

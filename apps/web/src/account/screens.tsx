// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useSearch } from '@tanstack/react-router';
import { GradualSignUp } from './sign-up/flow.tsx';

export function SignUpPage() {
  return <GradualSignUp search={useSearch({ from: '/sign-up' })} />;
}

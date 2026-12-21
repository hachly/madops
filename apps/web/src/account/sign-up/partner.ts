// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useEffect, useState } from 'react';

interface Attribution {
  referralClick?: string;
  recruitClick?: string;
}

export function usePartnerAttribution(enabled: boolean): Attribution {
  const [attribution, setAttribution] = useState<Attribution>({});
  useEffect(() => {
    if (!enabled) return;
    const receive = (event: Event) => {
      if (event instanceof CustomEvent) setAttribution(event.detail as Attribution);
    };
    window.addEventListener('partner-attribution', receive);
    const script = document.createElement('script');
    script.src = '/partner.js';
    script.dataset['signupForm'] = 'true';
    document.head.append(script);
    return () => {
      script.remove();
      window.removeEventListener('partner-attribution', receive);
    };
  }, [enabled]);
  return attribution;
}

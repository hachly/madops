// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { PieceAuth, Property } from '@activepieces/pieces-framework';
import { testConnection, type Connection } from './api.ts';

export const madopsAuth = PieceAuth.CustomAuth({
  description: 'Make a key in madOps under **Settings, API keys**. It acts with the rights and Sub-accounts given to it.',
  required: true,
  props: {
    apiKey: PieceAuth.SecretText({
      displayName: 'API Key',
      description: 'It starts with psk_. Triggers need the Apps right to manage settings, and view in the module of their event.',
      required: true,
    }),
    subAccountId: Property.ShortText({
      displayName: 'Sub-account ID',
      description:
        'For a key that reaches several Sub-accounts: the one its calls act in unless a step names another. Leave it empty for a key made for one Sub-account, or for a master key.',
      required: false,
    }),
  },
  validate: ({ auth }) => testConnection(auth),
});

export const connectionOf = (auth: { props: Connection }): Connection => auth.props;

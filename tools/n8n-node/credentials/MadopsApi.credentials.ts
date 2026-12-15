// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { ICredentialType, INodeProperties } from '../n8n.ts';

export class MadopsApi implements ICredentialType {
  name = 'madopsApi';

  displayName = 'madOps API';

  icon = 'file:../nodes/Madops/madops.svg' as const;

  properties: INodeProperties[] = [
    {
      displayName: 'App Address',
      name: 'baseUrl',
      type: 'string',
      default: '',
      required: true,
      placeholder: 'https://app.youragency.com',
      description:
        "The address you open madOps at: your agency's own app address, or your server's for a self-hosted madOps. It must start with https:// (http:// only for localhost).",
    },
    {
      displayName: 'API Key',
      name: 'apiKey',
      type: 'string',
      typeOptions: { password: true },
      default: '',
      required: true,
      placeholder: 'psk_...',
      description:
        'A key made in madOps under Settings, API keys. It acts with the rights and Sub-accounts given to it. The trigger needs the Apps right to manage settings, and view in each module whose events it subscribes to.',
    },
    {
      displayName: 'Sub-account ID',
      name: 'subAccountId',
      type: 'string',
      default: '',
      description:
        'For a key that reaches several Sub-accounts: the one its calls act in unless a node names another. Leave it empty for a key made for one Sub-account, or for a master key.',
    },
  ];
}

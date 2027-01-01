// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { ICredentialDataDecryptedObject, ICredentialTestRequest, ICredentialType, IHttpRequestOptions, INodeProperties } from 'n8n-workflow';
import { withKey } from '../nodes/Madops/address.ts';

export class MadopsApi implements ICredentialType {
  name = 'madopsApi';

  displayName = 'madOps API';

  icon = { light: 'file:../nodes/Madops/madops.svg', dark: 'file:../nodes/Madops/madops.dark.svg' } as const;

  documentationUrl = 'https://github.com/hachly/madops/tree/main/tools/n8n-node#credentials-madops-api';

  properties: INodeProperties[] = [
    {
      displayName: 'App Address',
      name: 'baseUrl',
      type: 'string',
      default: 'https://api.chtly.com',
      required: true,
      description: "Leave it as it is, unless you host madOps yourself: then give your server's address. It must start with https:// (http:// only for localhost).",
    },
    {
      displayName: 'API Key',
      name: 'apiKey',
      type: 'string',
      typeOptions: { password: true },
      default: '',
      required: true,
      placeholder: 'e.g. psk_...',
      description:
        'A key made in madOps under Settings, API keys. It acts with the rights and Sub-accounts given to it. The trigger needs only view in the module of each event it starts on, such as Contacts for Contact Created.',
    },
    {
      displayName: 'Sub-Account ID',
      name: 'subAccountId',
      type: 'string',
      default: '',
      description:
        'For a key that reaches several Sub-accounts: the one its calls act in unless a node names another. Leave it empty for a key made for one Sub-account, or for a master key.',
    },
  ];

  authenticate = (credentials: ICredentialDataDecryptedObject, request: IHttpRequestOptions): Promise<IHttpRequestOptions> => withKey(credentials, request);

  test: ICredentialTestRequest = {
    request: {
      url: '={{$credentials.baseUrl.trim().replace(/\\/+$/, "").replace(/\\/api$/, "")}}/api/session/get',
      headers: { accept: 'application/json', 'Sub-Account-Id': '={{($credentials.subAccountId || "").trim() || undefined}}' },
    },
    rules: [
      { type: 'responseCode', properties: { value: 401, message: 'madOps refused the API key. Copy it again from Settings, API keys, or make a new one.' } },
      { type: 'responseCode', properties: { value: 403, message: 'The API key may not act in that Sub-account. Check the Sub-account ID and the rights of the key.' } },
      { type: 'responseCode', properties: { value: 404, message: 'Nothing found there. Check the App Address, and give the Sub-account ID if the key reaches several Sub-accounts.' } },
      { type: 'responseSuccessBody', properties: { key: 'data.principal', value: undefined, message: 'Something other than madOps answered there. Check the App Address.' } },
    ] as NonNullable<ICredentialTestRequest['rules']>,
  };
}

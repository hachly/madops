// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { ADDRESS } from './src/address.ts';

export const BROWSERS = ['chrome', 'edge', 'firefox'] as const;
export type Browser = (typeof BROWSERS)[number];

export function manifestFor(browser: Browser, version: string, address = ADDRESS): object {
  const { origin, protocol, hostname } = new URL(address);
  const firefox = browser === 'firefox';
  return {
    manifest_version: 3,
    name: 'madOps: save a Contact from any page',
    short_name: 'madOps',
    version,
    description: "Save whoever you're looking at to madOps as a Contact: a LinkedIn, X or Google Maps page, or details you highlight.",
    homepage_url: 'https://madops.ai',
    icons: { 16: 'icons/16.png', 32: 'icons/32.png', 48: 'icons/48.png', 128: 'icons/128.png' },
    action: { default_popup: 'popup.html', default_title: 'Save to madOps', default_icon: { 16: 'icons/16.png', 32: 'icons/32.png' } },
    options_ui: { page: 'setup.html', open_in_tab: true },
    commands: { _execute_action: { suggested_key: { default: 'Alt+Shift+M' } } },
    permissions: ['activeTab', 'contextMenus', 'scripting', 'storage'],
    host_permissions: [`${protocol}//${hostname}/*`],
    content_security_policy: {
      extension_pages: `default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self'; connect-src ${origin}; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`,
    },
    background: firefox ? { scripts: ['js/background.js'], type: 'module' } : { service_worker: 'js/background.js', type: 'module' },
    ...(firefox
      ? {
          browser_specific_settings: {
            gecko: {
              id: 'save-contact@madops.ai',
              strict_min_version: '142.0',
              data_collection_permissions: { required: ['personallyIdentifyingInfo', 'authenticationInfo', 'websiteContent', 'browsingActivity'] },
            },
          },
        }
      : { minimum_chrome_version: '116' }),
  };
}

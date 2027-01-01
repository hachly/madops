// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Transport } from '../core/api.ts';

const STALLED_MS = 60_000;
const ANSWER_MS = 150_000;
const READ_MS = 20_000;

export const transport: Transport = (request) =>
  new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    let timer = 0;
    const wait = (ms: number) => {
      clearTimeout(timer);
      timer = window.setTimeout(() => xhr.abort(), ms);
    };
    const lost = (why: string) => () => {
      clearTimeout(timer);
      reject(new Error(why));
    };
    xhr.open(request.method, request.url);
    for (const [name, value] of Object.entries(request.headers)) xhr.setRequestHeader(name, value);
    xhr.onload = () => {
      clearTimeout(timer);
      resolve({ status: xhr.status, text: xhr.responseText });
    };
    xhr.onerror = lost('the connection failed');
    xhr.onabort = lost('no answer in time');
    if (request.onProgress) {
      const { onProgress } = request;
      xhr.upload.onprogress = (event) => {
        wait(STALLED_MS);
        onProgress(event.total > 0 ? event.loaded / event.total : 0);
      };
      xhr.upload.onload = () => wait(ANSWER_MS);
    }
    wait(request.onProgress ? STALLED_MS : READ_MS);
    xhr.send(request.body ?? null);
  });

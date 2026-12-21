// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

const { chromium } = require(process.env.MADOPS_SITES_PLAYWRIGHT ||
  require('node:module').createRequire(process.cwd() + '/tests/package.json').resolve('@playwright/test'))
const base = 'https://draft.invalid'
const policy = "default-src 'none'; style-src 'unsafe-inline' data:; img-src data:; font-src data:; base-uri 'none'; form-action 'none'"

async function capture(browser, { html, address, paths }, width, height, report) {
  const context = await browser.newContext({ viewport: { width, height }, serviceWorkers: 'block', acceptDownloads: false })
  const page = await context.newPage()
  await context.route('**/*', route => {
    const request = route.request()
    if (request.url() === address && request.isNavigationRequest() && request.frame() === page.mainFrame()) {
      return route.fulfill({ contentType: 'text/html', body: html, headers: { 'Content-Security-Policy': policy } })
    }
    return route.fulfill({ status: 204 })
  })
  page.on('pageerror', () => report({ code: 'script' }))
  page.on('console', line => {
    if (line.type() === 'error' && !line.text().includes('Content Security Policy')) report({ code: 'console' })
  })
  await page.goto(address, { timeout: 8000, waitUntil: 'load' })
  const results = await page.evaluate(paths => {
    const problems = []
    const path = value => value.replace(/\/$/, '') || '/'
    if (document.documentElement.scrollWidth > innerWidth + 1) problems.push({ code: 'overflow', width: innerWidth })
    for (const link of document.querySelectorAll('a[href]')) {
      const href = link.getAttribute('href').trim()
      const label = (link.innerText || link.getAttribute('aria-label') || link.querySelector('img')?.alt || '').trim().slice(0, 90)
      if (!href || href === '#') { problems.push({ code: 'destination', label }); continue }
      let target
      try { target = new URL(href, location.href) } catch { problems.push({ code: 'destination', label }); continue }
      if (!['https:', 'http:', 'mailto:', 'tel:', 'sms:'].includes(target.protocol)) problems.push({ code: 'destination', label })
      if (target.origin !== location.origin) continue
      if (path(target.pathname) === path(location.pathname) && target.hash) {
        let name = target.hash.slice(1)
        try { name = decodeURIComponent(name) } catch {}
        if (!document.getElementById(name) && !document.getElementsByName(name).length) problems.push({ code: 'section', label })
      } else if (!paths.some(p => path(p) === path(target.pathname))) problems.push({ code: 'page', label })
    }
    for (const form of document.forms) {
      if (!form.querySelector('input:not([type=hidden]),textarea,select')) problems.push({ code: 'fields' })
      if (!form.querySelector('button:not([type]),[type=submit]')) problems.push({ code: 'submit' })
      for (const field of form.elements) {
        if (field.required && !field.name) problems.push({ code: 'required' })
      }
    }
    return problems
  }, paths)
  results.forEach(report)
  const image = await page.screenshot({ type: 'jpeg', quality: 72, animations: 'disabled', timeout: 6000 })
  await context.close()
  return { width, height, jpeg: image.toString('base64') }
}

async function verify({ html, pages, id }) {
  const url = new URL(pages.find(page => page.id === id).path, base)
  if (url.origin !== base || typeof html !== 'string') throw Error('Invalid page')
  const input = { html, address: url.href, paths: pages.map(page => page.path) }
  const findings = new Map()
  const report = finding => { if (findings.size < 25) findings.set(JSON.stringify(finding), finding) }
  const browser = await chromium.launch({ timeout: 8000 })
  const timer = setTimeout(() => void browser.close().catch(() => {}), 21000)
  try {
    const desktop = await capture(browser, input, 1440, 900, report)
    const phone = await capture(browser, input, 390, 844, report)
    return { screens: [desktop, phone], findings: [...findings.values()] }
  } finally {
    clearTimeout(timer)
    await browser.close()
  }
}

if (process.argv.includes('--serve')) {
  require('node:http').createServer(async (req, res) => {
    if (req.method === 'GET' && req.url === '/health') return res.writeHead(200).end('ok')
    if (req.method !== 'POST' || req.url !== '/verify') return res.writeHead(404).end()
    try {
      const chunks = []
      let size = 0
      for await (const chunk of req) {
        size += chunk.length
        if (size > 24 * 1024 * 1024) return res.writeHead(413).end()
        chunks.push(chunk)
      }
      const result = await verify(JSON.parse(Buffer.concat(chunks).toString()))
      res.writeHead(200, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' }).end(JSON.stringify(result))
    } catch {
      res.writeHead(503).end()
    }
  }).listen(Number(process.env.PORT || 8080))
} else {
  verify(JSON.parse(require('node:fs').readFileSync(0, 'utf8')))
    .then(result => process.stdout.write(JSON.stringify(result)))
    .catch(() => { process.exitCode = 1 })
}

// Prueba de extremo a extremo de la PWA con un navegador real contra el binario real de jarvis-cloud.
// Uso: BASE=http://127.0.0.1:3055 TOKEN=... [SHOT_DIR=docs/img] node e2e/pwa.mjs   (requiere `npm i playwright`)
import { chromium } from 'playwright';
import assert from 'node:assert/strict';

const BASE = process.env.BASE ?? 'http://127.0.0.1:3055';
const TOKEN = process.env.TOKEN;
const SHOT = process.env.SHOT_DIR;
assert(TOKEN, 'define TOKEN');

const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 390, height: 800 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
const page = await ctx.newPage();
const consoleErrors = [];
page.on('pageerror', (e) => consoleErrors.push(String(e)));

// 1. Token incorrecto
await page.goto(`${BASE}/app`);
await page.fill('#token', 'token-incorrecto-token-incorrecto-1');
await page.click('#login-form button');
await page.waitForFunction(() => document.querySelector('#login-error').textContent.includes('Token inválido'));

// 2. Servidor dormido (Render gratis): dos 503 y luego responde; la app espera y entra sola
let hits = 0;
await page.route('**/api/status', (route) => (hits++ < 2 ? route.fulfill({ status: 503, body: 'waking' }) : route.continue()));
await page.fill('#token', TOKEN);
await page.click('#login-form button');
await page.waitForFunction(() => document.querySelector('#login-error').textContent.includes('Despertando'));
await page.waitForSelector('#app:not([hidden])', { timeout: 30000 });
assert(hits >= 3, 'reintentó hasta que despertó');
await page.unroute('**/api/status');

// 3. Orden rápida, sin LLM
await page.fill('#msg', 'pon un temporizador de 2 minutos');
await page.press('#msg', 'Enter');
await page.waitForFunction(() => [...document.querySelectorAll('.msg')].some((m) => m.textContent.startsWith('Listo, temporizador')));

// 4. Lo que escribe el usuario (o diga un correo) nunca se ejecuta como HTML
await page.fill('#msg', '<img src=x onerror=window.__xss=1>');
await page.press('#msg', 'Enter');
await page.waitForFunction(() => document.querySelectorAll('.msg.me').length === 2);
await page.waitForTimeout(300);
assert.equal(await page.evaluate(() => Boolean(window.__xss)), false, 'XSS ejecutado');

// 4b. Foto: la imagen se reduce en el navegador y viaja al servidor (sin modelo de visión configurado, avisa qué falta)
const PNG_1X1 = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4z8AARAwQCgAf7gP9i18U1AAAAABJRU5ErkJggg==', 'base64');
await page.setInputFiles('#photo', { name: 'oferta.png', mimeType: 'image/png', buffer: PNG_1X1 });
await page.waitForFunction(() => [...document.querySelectorAll('.msg.err')].some((m) => m.textContent.includes('modelo con visión')), null, { timeout: 15000 });

// 5. Pestañas y estado
if (SHOT) await page.screenshot({ path: `${SHOT}/pwa-chat.png` });
for (const tab of ['tasks', 'jobs', 'settings']) {
  await page.click(`nav button[data-tab=${tab}]`);
  await page.waitForTimeout(400);
  if (SHOT) await page.screenshot({ path: `${SHOT}/pwa-${tab}.png` });
}
const rows = await page.$$eval('#status li', (l) => l.map((x) => x.textContent));
assert(rows.some((r) => r.startsWith('PC')) && rows.some((r) => r.startsWith('Google')), rows.join('|'));

// 6. El service worker se registra y la política CSP no rompe la app
await page.waitForFunction(async () => (await navigator.serviceWorker.getRegistrations()).length === 1);
assert.deepEqual(consoleErrors, []);
await browser.close();
console.log('PWA OK');

// Graba un video corto de la PWA contra un jarvis-cloud local (con datos de ejemplo).
// Uso: BASE=... TOKEN=... OUT_DIR=docs/img node e2e/demo.mjs   → OUT_DIR/demo.webm
import { chromium } from 'playwright';
import { renameSync } from 'node:fs';

const BASE = process.env.BASE ?? 'http://127.0.0.1:3055';
const TOKEN = process.env.TOKEN;
const OUT = process.env.OUT_DIR ?? '.';
const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 390, height: 780 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true, recordVideo: { dir: OUT, size: { width: 390, height: 780 } } });
const page = await ctx.newPage();
const pause = (ms) => page.waitForTimeout(ms);
const say = async (text) => {
  const before = (await page.$$('.msg')).length;
  await page.click('#msg');
  await page.keyboard.type(text, { delay: 45 });
  await pause(250);
  await page.press('#msg', 'Enter');
  await page.waitForFunction((n) => document.querySelectorAll('.msg').length >= n && !document.querySelector('.msg:last-child')?.textContent.startsWith('…'), before + 2);
  await pause(1300);
};

await page.goto(`${BASE}/app`);
await pause(700);
await page.fill('#token', TOKEN);
await pause(500);
await page.click('#login-form button');
await page.waitForSelector('#app:not([hidden])');
await pause(1200);
await say('¿qué hora es?');
await say('pon un temporizador de 10 minutos');
for (const tab of ['tasks', 'jobs', 'settings']) {
  await page.click(`nav button[data-tab=${tab}]`);
  await pause(2200);
}
await page.click('nav button[data-tab=jobs]');
await pause(800);
await page.selectOption('#jobs li:nth-child(2) select', 'interview');
await pause(1800);
await page.click('nav button[data-tab=chat]');
await pause(1200);
const video = page.video();
await ctx.close();
renameSync(await video.path(), `${OUT}/demo.webm`);
await browser.close();
console.log('video listo');

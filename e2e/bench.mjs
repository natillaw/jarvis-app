// Mide la latencia de órdenes rápidas contra un jarvis-cloud local (sin LLM ni red externa) y escribe docs/metrics.json.
// Uso: BASE=http://127.0.0.1:3055 TOKEN=... [OUT=docs/metrics.json] node e2e/bench.mjs
import { writeFileSync } from 'node:fs';

const BASE = process.env.BASE ?? 'http://127.0.0.1:3055';
const TOKEN = process.env.TOKEN;
if (!TOKEN) throw new Error('define TOKEN');
const N = Number(process.env.N ?? 300);
const H = { Authorization: `Bearer ${TOKEN}`, 'Content-Type': 'application/json' };

async function time(path, init) {
  const t0 = performance.now();
  const r = await fetch(BASE + path, { headers: H, ...init });
  await r.arrayBuffer();
  if (!r.ok) throw new Error(`${path} -> ${r.status}`);
  return performance.now() - t0;
}
const pct = (xs, p) => xs[Math.min(xs.length - 1, Math.round((xs.length - 1) * p))];
const stats = (xs) => {
  xs = [...xs].sort((a, b) => a - b);
  return { n: xs.length, p50_ms: +pct(xs, 0.5).toFixed(2), p95_ms: +pct(xs, 0.95).toFixed(2), p99_ms: +pct(xs, 0.99).toFixed(2), max_ms: +xs.at(-1).toFixed(2) };
};

const cmd = (text) => ({ method: 'POST', body: JSON.stringify({ text }) });
for (let i = 0; i < 20; i++) await time('/api/command', cmd('¿qué hora es?')); // calentamiento

const out = { measured_at: new Date().toISOString(), note: 'Servidor local en la misma máquina, sin LLM ni red externa: mide el coste del propio JARVIS (HTTP + ruta rápida + habilidad).', results: {} };
const cases = {
  'GET /health': () => time('/health', { headers: {} }),
  'Orden rápida: «¿qué hora es?»': () => time('/api/command', cmd('¿qué hora es?')),
  'Orden rápida: temporizador': () => time('/api/command', cmd('pon un temporizador de 5 minutos')),
  'GET /api/tasks': () => time('/api/tasks'),
  'GET /api/jobs': () => time('/api/jobs'),
};
for (const [name, fn] of Object.entries(cases)) {
  const xs = [];
  for (let i = 0; i < N; i++) xs.push(await fn());
  out.results[name] = stats(xs);
}
// Cargas concurrentes: 20 clientes a la vez
const conc = [];
await Promise.all(Array.from({ length: 20 }, async () => { for (let i = 0; i < 15; i++) conc.push(await time('/api/command', cmd('¿qué hora es?'))); }));
out.results['20 clientes a la vez: «¿qué hora es?»'] = stats(conc);

const path = process.env.OUT;
if (path) writeFileSync(path, JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));

'use strict';
// Todo el contenido dinámico se inserta con textContent (nunca como HTML): lo que dicen los correos o la web no ejecuta código.
const $ = (id) => document.getElementById(id);
const KEY = 'jarvis.token';
const STATUS_ES = { saved: 'Guardada', applied: 'Enviada', screening: 'En filtro', interview: 'Entrevista', offer: 'Oferta', rejected: 'Rechazo', withdrawn: 'Retirada' };
let token = '';
try { token = localStorage.getItem(KEY) || ''; } catch (_) { /* almacenamiento bloqueado: se pedirá el token cada vez */ }

function el(tag, props = {}, ...kids) {
  const e = document.createElement(tag);
  Object.assign(e, props);
  for (const k of kids) e.append(k);
  return e;
}

async function api(path, opts = {}) {
  const r = await fetch(path, {
    ...opts,
    headers: { 'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json' },
  });
  if (r.status === 401) { logout(); throw new Error('Token inválido'); }
  if (r.status === 429) throw new Error('Demasiados intentos; espera un minuto');
  const data = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(data.error || 'Error ' + r.status);
  return data;
}

function show(authed) {
  $('login').hidden = authed;
  $('app').hidden = !authed;
}

function logout() {
  token = '';
  try { localStorage.removeItem(KEY); } catch (_) {}
  show(false);
}

// ── Chat y voz ──
const log = $('log');
function bubble(text, cls = '') {
  const b = el('div', { className: 'msg ' + cls, textContent: text });
  log.append(b);
  log.scrollTop = log.scrollHeight;
  return b;
}

function speak(text, lang) {
  if (!$('speak').checked || !('speechSynthesis' in window)) return;
  speechSynthesis.cancel();
  const u = new SpeechSynthesisUtterance(text);
  u.lang = lang === 'en' ? 'en-US' : 'es-ES';
  speechSynthesis.speak(u);
}

let busy = false;
async function send(text) {
  text = text.trim();
  if (!text || busy) return;
  busy = true;
  bubble(text, 'me');
  const wait = bubble('…');
  try {
    const r = await api('/api/command', { method: 'POST', body: JSON.stringify({ text }) });
    wait.textContent = r.text || '(sin respuesta)';
    speak(r.text, r.language);
    if ((r.actions || []).some((a) => a.skill === 'tasks')) loadTasks();
    if ((r.actions || []).some((a) => a.skill === 'jobs')) loadJobs();
  } catch (e) {
    wait.textContent = e.message;
    wait.classList.add('err');
  } finally { busy = false; }
}

$('chat-form').addEventListener('submit', (e) => {
  e.preventDefault();
  const t = $('msg').value;
  $('msg').value = '';
  send(t);
});

const SR = window.SpeechRecognition || window.webkitSpeechRecognition;
let rec = null;
if (!SR) {
  $('mic').hidden = true; // p. ej. Firefox: se puede escribir igualmente
} else {
  $('mic').addEventListener('click', () => {
    if (rec) { rec.stop(); return; }
    rec = new SR();
    rec.lang = navigator.language && navigator.language.startsWith('en') ? 'en-US' : 'es-ES';
    rec.interimResults = false;
    rec.onresult = (ev) => send(ev.results[0][0].transcript);
    rec.onerror = (ev) => { if (ev.error !== 'no-speech' && ev.error !== 'aborted') bubble('Micrófono: ' + ev.error, 'err'); };
    rec.onend = () => { rec = null; $('mic').classList.remove('rec'); };
    $('mic').classList.add('rec');
    rec.start();
  });
}

// ── Foto: oferta, recibo o nota ──
async function downscale(file, max = 1280) {
  const bmp = await createImageBitmap(file).catch(() => { throw new Error('No pude leer esa imagen'); });
  const k = Math.min(1, max / Math.max(bmp.width, bmp.height));
  const c = el('canvas', { width: Math.round(bmp.width * k), height: Math.round(bmp.height * k) });
  c.getContext('2d').drawImage(bmp, 0, 0, c.width, c.height);
  return c.toDataURL('image/jpeg', 0.8);
}
$('cam').addEventListener('click', () => $('photo').click());
$('photo').addEventListener('change', async () => {
  const file = $('photo').files[0];
  $('photo').value = '';
  if (!file || busy) return;
  busy = true;
  bubble('📷 ' + file.name.slice(0, 40), 'me');
  const wait = bubble('Mirando la foto…');
  try {
    const r = await api('/api/capture', { method: 'POST', body: JSON.stringify({ image: await downscale(file), hint: $('msg').value }) });
    wait.textContent = r.summary;
    if (r.kind === 'job') loadJobs();
  } catch (e) { wait.textContent = e.message; wait.classList.add('err'); } finally { busy = false; }
});

// ── Tareas ──
async function loadTasks() {
  const ul = $('tasks');
  ul.replaceChildren();
  try {
    const { tasks } = await api('/api/tasks');
    if (!tasks.length) ul.append(el('li', { className: 'empty', textContent: 'Nada pendiente. Dile a Jarvis «apunta que…».' }));
    for (const t of tasks) {
      const when = t.remind_at ? new Date(t.remind_at).toLocaleString([], { dateStyle: 'short', timeStyle: 'short' }) : '';
      const done = el('button', { textContent: '✓', title: 'Hecha' });
      done.addEventListener('click', async () => { await api('/api/tasks/' + t.id + '/done', { method: 'POST', body: '{}' }); loadTasks(); });
      const habit = t.repeat ? ' · 🔁 ' + (t.repeat === 'daily' ? 'diario' : 'semanal') + (t.completions ? ' · racha ' + t.completions : '') : '';
      ul.append(el('li', {}, el('span', {}, t.text, when || habit ? el('small', { textContent: (when ? '⏰ ' + when : '') + habit }) : ''), done));
    }
  } catch (e) { ul.append(el('li', { className: 'err', textContent: e.message })); }
}

// ── Empleo ──
async function loadJobs() {
  const ul = $('jobs');
  ul.replaceChildren();
  $('counts').replaceChildren();
  try {
    const { applications, counts } = await api('/api/jobs');
    for (const [k, n] of Object.entries(counts)) if (n) $('counts').append(el('span', { className: 'chip', textContent: STATUS_ES[k] + ' ' + n }));
    if (!applications.length) ul.append(el('li', { className: 'empty', textContent: 'Sin postulaciones. Dile «registra una postulación en Acme como Backend».' }));
    for (const a of applications) {
      const sel = el('select', { ariaLabel: 'Estado de ' + a.company });
      for (const [k, v] of Object.entries(STATUS_ES)) sel.append(el('option', { value: k, textContent: v, selected: k === a.status }));
      sel.addEventListener('change', async () => { await api('/api/jobs/' + a.id + '/status', { method: 'POST', body: JSON.stringify({ status: sel.value }) }); loadJobs(); });
      const days = Math.floor((Date.now() - new Date(a.updated)) / 864e5);
      const meta = a.role + ' · hace ' + days + ' d' + (a.interview_at ? ' · 📅 ' + new Date(a.interview_at).toLocaleString([], { dateStyle: 'short', timeStyle: 'short' }) : '');
      ul.append(el('li', {}, el('span', {}, a.company, el('small', { textContent: meta })), sel));
    }
  } catch (e) { ul.append(el('li', { className: 'err', textContent: e.message })); }
}

// ── Ajustes y estado ──
async function loadStatus() {
  const ul = $('status');
  ul.replaceChildren();
  const dots = $('dots');
  dots.replaceChildren();
  try {
    const s = await api('/api/status');
    const rows = [
      ['PC', s.pc_online ? 'on' : 'off', s.pc_online ? 'conectado' : 'apagado (las órdenes de PC esperan)'],
      ['Google', s.google === null ? 'na' : s.google ? 'on' : 'off', s.google === null ? 'no configurado' : s.google ? 'conectado' : 'sin conectar'],
      ['Avisos al móvil', s.push ? 'on' : 'off', s.push ? 'ntfy activo' : 'configura NTFY_TOPIC'],
      ['Resumen diario', s.briefing_time ? 'on' : 'na', s.briefing_time || 'desactivado'],
    ];
    for (const [name, st, text] of rows) {
      ul.append(el('li', {}, el('span', {}, name, el('small', { textContent: text })), el('span', { className: 'dot ' + st })));
      if (name !== 'Resumen diario') dots.append(el('span', { className: 'dot ' + st, textContent: name }));
    }
    $('google-btn').hidden = s.google !== false;
  } catch (e) { ul.append(el('li', { className: 'err', textContent: e.message })); }
}

$('google-btn').addEventListener('click', async () => {
  try { location.href = (await api('/api/google/url')).url; } catch (e) { bubble(e.message, 'err'); }
});
$('logout').addEventListener('click', logout);
$('export').addEventListener('click', async () => {
  try {
    const r = await fetch('/api/export', { headers: { Authorization: 'Bearer ' + token } });
    if (!r.ok) throw new Error('Error ' + r.status);
    const a = el('a', { href: URL.createObjectURL(await r.blob()), download: 'jarvis-export.json' });
    a.click();
    URL.revokeObjectURL(a.href);
  } catch (e) { bubble(e.message, 'err'); }
});
try { $('speak').checked = localStorage.getItem('jarvis.speak') === '1'; } catch (_) {}
$('speak').addEventListener('change', () => { try { localStorage.setItem('jarvis.speak', $('speak').checked ? '1' : '0'); } catch (_) {} });

// ── Pestañas ──
const loaders = { tasks: loadTasks, jobs: loadJobs, settings: loadStatus };
for (const b of document.querySelectorAll('nav button')) {
  b.addEventListener('click', () => {
    for (const x of document.querySelectorAll('nav button')) x.classList.toggle('on', x === b);
    for (const t of document.querySelectorAll('.tab')) t.hidden = t.id !== 'tab-' + b.dataset.tab;
    (loaders[b.dataset.tab] || (() => {}))();
  });
}

// ── Inicio de sesión ──
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function enter() {
  try {
    // Hostings gratuitos (Render) duermen el servidor: al abrir la app se despierta solo y tarda hasta ~1 min.
    for (let i = 0; ; i++) {
      try { await api('/api/status'); break; } catch (e) {
        const waking = e instanceof TypeError || /^Error 50[234]$/.test(e.message);
        if (!waking || i >= 25) throw e;
        $('login-error').textContent = 'Despertando el servidor… (puede tardar hasta un minuto)';
        $('login').hidden = false; $('app').hidden = true;
        await sleep(4000);
      }
    }
    $('login-error').textContent = '';
    show(true);
    loadStatus();
    if (!log.children.length) bubble('Hola, soy JARVIS. Escribe o pulsa 🎙 para hablarme.');
  } catch (e) {
    $('login-error').textContent = e.message;
    show(false);
  }
}
$('login-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  token = $('token').value.trim();
  $('login-error').textContent = '';
  try { localStorage.setItem(KEY, token); } catch (_) {}
  $('token').value = '';
  await enter();
});

if ('serviceWorker' in navigator) navigator.serviceWorker.register('/sw.js').catch(() => {});
if (token) enter(); else show(false);

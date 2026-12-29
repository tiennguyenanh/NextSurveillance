'use strict';
// Texts are in /lang/<code>.json, one file for each language, always complete: what has no translation comes in English.
let T = {}, lang = 'en', langs = [];
async function speak(want) {
  langs = await (await fetch('/lang')).json();
  const has = c => langs.find(l => l.code.toLowerCase() === c.toLowerCase())?.code, near = c => {
    const [a, ...r] = c.split('-'); if (a === 'zh') return r.some(x => /^(hant|tw|hk|mo)$/i.test(x)) ? 'zh-TW' : 'zh-CN';
    return has(a) || langs.find(l => l.code.split('-')[0] === a)?.code;
  };
  lang = [want || localStorage.lang, ...navigator.languages || [navigator.language]].filter(Boolean).map(c => has(c) || near(c)).find(Boolean) || 'en';
  T = await (await fetch(`/lang/${lang}.json`)).json();
}
const dated = (d, o) => { try { return d.toLocaleString(lang === 'en' ? 'en-GB' : lang, { hour12: false, ...o }); } catch { return d.toLocaleString('en-GB', { hour12: false, ...o }); } };
const pad = n => String(n).padStart(2, '0'), clockat = s => new Date(s * 1000).toLocaleTimeString('vi'); // 09:05:07, whatever the language
const t = k => T[k] ?? k, $ = s => document.querySelector(s), main = $('#main'), nav = $('#nav');
// Build elements without innerHTML, so camera names can never be interpreted as HTML.
function h(tag, a, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(a || {})) k.startsWith('on') ? e.addEventListener(k.slice(2), v) : k in e && k !== 'style' && k !== 'list' ? e[k] = v : e.setAttribute(k, v);
  e.append(...kids.flat().filter(x => x != null && x !== false)); return e;
}
function toast(m) { const x = $('#toast'); x.textContent = m; x.classList.add('on'); clearTimeout(toast.t); toast.t = setTimeout(() => x.classList.remove('on'), 4000); }
async function api(path, method, body) {
  let r;
  try { r = await fetch('/api/' + path, { method: method || 'GET', headers: body ? { 'content-type': 'application/json' } : {}, body: body && JSON.stringify(body), signal: method ? undefined : AbortSignal.timeout?.(20000) }); }
  catch { throw Error(t('e_net')); }
  const j = await r.json().catch(() => ({}));
  if (r.status === 401 && j.error === 'login') { account(false); throw Error(t('in')); }
  if (!r.ok) throw Error(T['e_' + j.error] ? t('e_' + j.error) : j.error || r.status);
  return j;
}
const keep = async body => { await api('settings', 'PUT', body); toast(t('saved')); };
const act = f => async e => { e?.preventDefault?.(); try { await f(e); } catch (x) { toast(x.message); } };

// Fill the screen with the picture and its boxes. iPhones can only do that for a bare video, without the boxes:
// there the page itself grows, turned on its side while the phone is upright.
function whole(el, name = t('whole')) {
  const b = h('button', { onclick: () => { if (document.fullscreenEnabled) return document.fullscreenElement ? document.exitFullscreen() : el.requestFullscreen(); b.textContent = el.classList.toggle('wide') ? t('small') : name; } }, name); return b;
}
// ---------- live player: WebRTC over UDP first (lowest delay), over TCP when packets get lost, HLS when neither works
// A stream that hesitates keeps its last picture; the new connection is made behind it and then takes its place.
const UDP = 0, TCP = 1, HLS = 2;
class Live {
  constructor(id, codec, spare, seen) { // spare: a lighter stream to use when this one cannot be shown; seen: the camera as the server has just described it
    this.seen = seen;
    this.id = id; this.spare = spare; this.codec = codec || ''; this.dead = this.late = this.shown = this.held = false; this.text = t('conn'); this.way = UDP; this.turn = 0; this.delay = 0; this.stalls = [];
    this.v = null; this.v = this.video(); this.st = h('div', { className: 'st' }, t('conn')); this.now = null; this.next = null;
    this.iv = setInterval(() => this.watch(), 500); this.start(); this.still();
  }
  still() { // a picture of this moment until the video is there
    const pic = this.pic = h('img', { className: 'still', alt: '', hidden: true }), get = () => { pic.src = `/api/still/${this.id.replace(/_s$/, '')}?${Date.now()}`; }, more = () => this.shown || this.dead || get();
    pic.onload = () => { if (this.shown || this.dead) return; if (!pic.isConnected) this.v.after(pic); if (this.busy) this.say(this.text, true); setTimeout(more, 1500); };
    pic.onerror = () => { if (this.busy && !this.shown) this.say(t('conn'), true); setTimeout(more, 5000); }; // the detector has none
    get();
  }
  video() { const v = h('video', { muted: this.v?.muted ?? true, autoplay: true, playsInline: true }); v.addEventListener('loadedmetadata', () => this.run(v)); return v; }
  // An iPhone that saves power starts no video before the page was touched: until then the pictures of the detector are shown
  run(v) { return v.play().then(() => this.hold(false), e => e.name === 'NotAllowedError' && this.hold(true)); }
  hold(on) { if (on === this.held || this.dead) return; this.held = on; if (on) this.waited = true; this.say(this.text, this.busy); }
  wake() { for (const c of [this.now, this.next, this.fill]) if (c?.v.paused) this.run(c.v); }
  empty() { clearTimeout(this.ft); const c = this.fill; this.fill = null; this.drop(c); }
  // Live video can only begin with a full picture, which some cameras send every few seconds only. When it takes long, the
  // NAS plays from its memory what has just been, until the live video has come.
  async head() {
    if (this.shown || this.fill || this.dead || !window.Hls?.isSupported()) return;
    const c = this.fill = { v: this.behind() };
    try { await this.hls(c, true); } catch { if (this.fill === c) this.empty(); return; }
    if (this.fill !== c) return; c.v.className = 'mem'; c.on = true; this.say(t('conn'), true);
  }
  behind() { const v = this.video(); v.className = 'wait'; this.v.after(v); return v; } // in the page, not only in memory: Safari starts no video that is not on the screen
  say(text, busy = false) { // busy: still opening, so a picture may be shown meanwhile
    this.busy = busy; this.text = text; const tap = this.held && (busy || this.shown), f = busy && !this.shown && this.fill?.on, p = busy && !this.shown && !f && this.pic?.naturalWidth > 0; if (this.pic) this.pic.hidden = !p;
    this.st.textContent = tap ? t('tap') : f ? t('ago') : p ? t('still') : text; this.st.hidden = !text && !tap; this.st.classList.toggle('over', this.shown || p || f); if (!busy) this.empty();
  }
  async start() {
    clearTimeout(this.tm); this.tm = 0; this.drop(this.next); this.next = null; if (this.dead) return;
    const tried = [], my = ++this.turn, old = () => this.dead || my !== this.turn;
    this.say(this.shown ? t('late') : t('conn'), true);
    const why = await this.offline(); if (old()) return;
    if (why) { this.way = UDP; this.stalls = []; this.say(why); return this.again(8000); } // the camera is away: that says nothing about the way to the browser
    const began = Date.now(), key = 'slow:' + this.id; clearTimeout(this.ft);
    if (!this.shown && this.way !== HLS) this.ft = setTimeout(() => this.head(), localStorage[key] ? 0 : 700);
    for (;;) {
      const c = this.next = { v: this.shown || this.now ? this.behind() : this.v };
      try { await (this.way === HLS ? this.hls(c) : this.rtc(c)); if (old()) return this.drop(c); if (!this.shown && this.way !== HLS && !this.waited) { if (Date.now() - began > 1500) localStorage[key] = 1; else delete localStorage[key]; } this.use(c); return; }
      catch (e) {
        this.drop(c); if (old()) return;
        tried.push(`${this.id.endsWith('_s') ? 'sub' : 'main'} ${['UDP', 'TCP', 'HLS'][this.way]}: ${e.message}`);
        if (this.way !== HLS) { this.way = HLS; continue; }
        if (this.spare) { if (/265/.test(this.codec)) sessionStorage.no265 = 1; this.id = this.spare; this.spare = null; this.codec = ''; this.way = UDP; continue; }
        this.way = UDP; await this.offline(); if (old()) return; this.say(/265/.test(this.codec) ? t('h265') : t('fail')); this.st.append(h('small', {}, tried.join(' · '))); return this.again(10000);
      }
    }
  }
  use(c) {
    if (c.v !== this.v) { c.v.className = ''; c.v.muted = this.v.muted; this.v.replaceWith(c.v); this.v = c.v; }
    this.drop(this.now); this.now = c; this.next = null; this.shown = true; this.late = false; this.delay = 0; this.count = -1; this.since = Date.now(); this.say(''); this.pic?.remove(); this.pic = null; this.told?.();
  }
  async upgrade(id, codec) { // try a better stream behind the picture that is shown, and keep the picture when it fails
    for (const by of ['rtc', 'hls']) {
      if (this.dead || this.next || this.late) return;
      const was = [this.id, this.codec], c = this.next = { v: this.behind() }; this.id = id;
      const go = this[by](c); [this.id, this.codec] = was; // the address was read at once
      try { await go; if (this.dead || this.next !== c) return this.drop(c); this.id = id; this.codec = codec; this.way = by === 'hls' ? HLS : UDP; this.spare = was[0]; return this.use(c); }
      catch { this.drop(c); if (this.next !== c) return; this.next = null; }
    }
    if (!this.dead) sessionStorage.no265 = 1;
  }
  async offline() { // reason the camera itself is unavailable, if any
    const c = this.seen || (await roster().catch(() => ({}))).cameras?.find(c => this.id === c.id || this.id === c.id + '_s'); this.seen = null;
    if (!c) return; this.codec = cname({ tracks: this.id === c.id ? c.tracks : c.sub_tracks }) || this.codec;
    return c.record && !c.online && [t('offline'), c.error].filter(Boolean).join(': ');
  }
  frames(v = this.v) { return v.getVideoPlaybackQuality?.().totalVideoFrames || v.currentTime; }
  again(ms) { clearTimeout(this.tm); this.tm = this.dead ? 0 : setTimeout(() => this.start(), ms); }
  watch() {
    if (!document.hidden) this.wake();
    if (!this.now) return; const now = Date.now(), n = this.frames();
    if (document.hidden || this.held) { this.since = now; return; }
    if (n !== this.count) {
      this.count = n; this.since = now;
      if (this.late) { this.late = false; this.turn++; clearTimeout(this.tm); this.tm = 0; this.drop(this.next); this.next = null; this.say(''); } // it came back by itself
    } else if (!this.late && now - this.since > 2000) { this.late = true; this.say(t('late')); }
    else if (this.late && !this.next && !this.waits && !this.tm && now - this.since > 5000) {
      this.stalls = this.stalls.filter(x => now - x < 600000).concat(now);
      if (this.way === UDP || this.way === TCP && this.stalls.length > 2) this.way++;
      this.waits = true; this.start().finally(() => { this.waits = false; });
    }
    this.stats();
  }
  async stats() { // how long pictures are held back, so that the boxes can wait as long
    const c = this.now, r = c?.rx && await c.rx.getStats().catch(() => null); if (!r || c !== this.now) return;
    for (const x of r.values()) if (x.type === 'inbound-rtp' && x.kind === 'video') {
      const n = x.jitterBufferEmittedCount - (c.n || 0), d = x.jitterBufferDelay - (c.d || 0); if (n > 0) this.delay = Math.min(10, d / n); c.n = x.jitterBufferEmittedCount; c.d = x.jitterBufferDelay;
    }
  }
  picture(v, ms) { // resolves once real video frames arrive; sound alone does not count
    return new Promise((ok, no) => { let end = Date.now() + ms; const x = setInterval(() => { if (this.held) end = Date.now() + ms; else if (v.videoWidth && this.frames(v) > 0) { clearInterval(x); ok(); } else if (Date.now() > end) { clearInterval(x); no(Error('timeout')); } }, 50); });
  }
  async rtc(c) {
    if (!window.RTCPeerConnection) throw Error('no webrtc');
    const id = this.id, pc = c.pc = new RTCPeerConnection();
    c.rx = pc.addTransceiver('video', { direction: 'recvonly' }).receiver; const snd = pc.addTransceiver('audio', { direction: 'recvonly' }).receiver;
    // a short buffer: time to ask again for lost packets
    for (const r of [c.rx, snd]) try { r.jitterBufferTarget = this.way === TCP ? 1000 : 600; } catch {}
    const ms = new MediaStream(); pc.ontrack = e => { ms.addTrack(e.track); c.v.srcObject = ms; };
    await pc.setLocalDescription(await pc.createOffer());
    if (pc.iceGatheringState !== 'complete') await new Promise(ok => { setTimeout(ok, 300); pc.addEventListener('icegatheringstatechange', () => pc.iceGatheringState === 'complete' && ok()); });
    const r = await fetch(`/live/${id}/whep`, { method: 'POST', headers: { 'content-type': 'application/sdp' }, body: pc.localDescription.sdp });
    if (r.status === 401) return api('cameras');
    if (r.status !== 201) throw Error('whep ' + r.status);
    let sdp = await r.text(); if (this.way === TCP) sdp = sdp.split('\r\n').filter(l => !/^a=candidate:.* udp /i.test(l)).join('\r\n');
    const full = () => c.pc === pc && !this.frames(c.v) && fetch('/api/full/' + id, { method: 'POST' }).catch(() => {}); // the camera may send one at once
    pc.onconnectionstatechange = () => { if (pc.connectionState === 'connected') { full(); setTimeout(full, 1000); } };
    const p = this.picture(c.v, 12000); p.catch(() => {}); // cameras send a full picture only every few seconds
    await pc.setRemoteDescription({ type: 'answer', sdp }); await p;
  }
  async hls(c, quick) { // quick: begin as late as possible, else with a buffer
    const u = `/live/${this.id}/index.m3u8`, v = c.v, p = this.picture(v, 20000); p.catch(() => {});
    if (window.Hls && Hls.isSupported()) {
      const x = c.hl = new Hls(quick ? { lowLatencyMode: true, maxBufferLength: 10, backBufferLength: 5 } : { lowLatencyMode: false, liveSyncDurationCount: 2, liveMaxLatencyDurationCount: 8, maxBufferLength: 10, backBufferLength: 10 });
      const bad = new Promise((_, no) => { let n = 0; x.on(Hls.Events.ERROR, (_, d) => { if (!d.fatal) return; if (d.type === 'networkError' && n++ < 5) setTimeout(() => c.hl === x && x.loadSource(u), 2000); else no(Error(d.details)); }); }); bad.catch(() => {});
      x.loadSource(u); x.attachMedia(v);
      try { await Promise.race([p, bad]); return; }
      catch (e) { if (quick || c.hl !== x || !v.canPlayType('application/vnd.apple.mpegurl')) throw e; x.destroy(); c.hl = null; v.removeAttribute('src'); } // Safari has a player of its own
      v.src = u.replace('/live/', '/flat/'); this.run(v); await this.picture(v, 15000);
    } else { v.src = u.replace('/live/', '/flat/'); await p; }
  }
  get hl() { return this.now?.hl; }
  drop(c) { if (!c) return; c.pc?.close(); c.hl?.destroy(); c.pc = c.hl = c.rx = null; c.v.srcObject = null; c.v.removeAttribute('src'); if (c.v !== this.v) c.v.remove(); }
  stop() { this.dead = true; this.turn++; clearInterval(this.iv); clearTimeout(this.tm); this.empty(); this.drop(this.next); this.drop(this.now); this.next = this.now = null; }
}
let asked; const roster = () => asked ||= api('cameras').finally(() => { asked = null; }); // many pictures ask at the same moment
let lives = [], timers = [], leave = [];
let woke = 0; // the touch that starts the held videos does not open the camera as well
for (const n of ['touchend', 'click']) addEventListener(n, e => {
  const l = lives.filter(l => l.held); if (l.length) { woke = Date.now(); l.forEach(l => l.wake()); }
  if (n === 'click' && Date.now() - woke < 700 && e.target.closest?.('.grid .tile')) { e.preventDefault(); e.stopPropagation(); woke = 0; }
}, true);
const hevc = () => !sessionStorage.no265 && !!(window.ManagedMediaSource || window.MediaSource)?.isTypeSupported('video/mp4; codecs="hvc1.1.6.L120.90"'); // iPhones have only the managed kind
function clear() { lives.forEach(l => l.stop()); lives = []; timers.forEach(clearInterval); timers = []; leave.forEach(f => f()); leave = []; main.classList.remove('fix'); main.replaceChildren(); }
const codec = c => c.tracks?.find?.(x => /26|AV1|VP/.test(typeof x === 'string' ? x : x.codec || '')) || '';
const nosub = c => !c.sub_url || c.sub_tracks?.length > 0 && !codec({ tracks: c.sub_tracks }); // M-JPEG: the detector can use it, browsers cannot
const cname = c => { const x = codec(c); return typeof x === 'string' ? x : x.codec; };

const COLOR = { person: '#f87171', bike: '#fbbf24', car: '#60a5fa', pet: '#c084fc' };

const pages = {
  async live() {
    let fresh = await api('cameras'), at = Date.now(); const all = fresh, cams = all.cameras.filter(c => c.enabled);
    if (!cams.length) return empty();
    const sizes = [1, 4, 8, 16], stored = +localStorage.view;
    let size = sizes.includes(stored) ? stored : sizes.find(n => n >= cams.length) || 16, first = cams.findIndex(c => c.id === sessionStorage.first), mine = [];
    if (first < 0) first = 0;
    const g = h('div', { className: 'grid' }), where = h('span', { className: 'dim' }), blind = h('span', { className: 'err', hidden: true });
    const look = r => { const b = r.cameras.filter(c => c.enabled && c.blind).map(c => c.name); blind.hidden = !b.length; blind.textContent = t('blinds') + b.join(', '); };
    const step = d => { const n = Math.ceil(cams.length / size); first = ((Math.floor(first / size) + d + n) % n) * size; show(); };
    const pick = sizes.map(n => h('button', { title: t('percam').replace('#', n), onclick: () => { size = n; localStorage.view = n; show(); } }, String(n)));
    const prev = h('button', { 'aria-label': t('prev'), title: t('prev'), onclick: () => step(-1) }, '‹'), next = h('button', { 'aria-label': t('next'), title: t('next'), onclick: () => step(1) }, '›');
    const show = () => { // only the cameras of this page are played
      mine.forEach(l => l.stop()); lives = lives.filter(l => !mine.includes(l)); mine = [];
      const n = Math.ceil(cams.length / size), page = Math.floor(first / size), list = cams.slice(page * size, (page + 1) * size);
      sessionStorage.first = list[0].id; g.className = 'grid g' + size;
      pick.forEach((b, i) => { b.classList.toggle('on', sizes[i] === size); b.setAttribute('aria-pressed', sizes[i] === size); });
      prev.hidden = next.hidden = where.hidden = n < 2; where.textContent = `${page + 1} / ${n}`;
      g.replaceChildren(...list.map(c => {
        // a single camera is shown in full quality when the browser can play it, small pictures use the light stream
        const full = nosub(c) || size === 1 && (!/265/.test(cname(c)) || hevc()), l = new Live(full ? c.id : c.id + '_s', full ? cname(c) : '', full && !nosub(c) ? c.id + '_s' : '', Date.now() - at < 15000 && fresh.cameras.find(x => x.id === c.id)); mine.push(l); lives.push(l);
        return h('button', { className: 'tile', id: 'live-' + c.id, title: t('full'), onclick: () => big(c) }, l.v, l.st, h('span', { className: 'cap' }, c.name));
      }), ...Array.from({ length: size - list.length }, () => h('div', { className: 'tile none' })));
    };
    const keys = e => { if ($('.big') || !g.isConnected) return; if (e.key === 'ArrowRight' && !next.hidden) step(1); if (e.key === 'ArrowLeft' && !prev.hidden) step(-1); };
    addEventListener('keydown', keys); leave.push(() => removeEventListener('keydown', keys));
    main.classList.add('fix'); main.append(h('div', { className: 'bar' }, h('span', { className: 'dim lbl' }, t('percams')), pick, blind, h('span', { className: 'sp' }), prev, where, next), h('div', { className: 'fill' }, g)); show();
    look(all); timers.push(setInterval(() => api('cameras').then(r => { fresh = r; at = Date.now(); look(r); }).catch(() => {}), 10000));
  },
  async ev() {
    const cams = (await api('cameras')).cameras, name = Object.fromEntries(cams.map(c => [c.id, c.name])); if (!cams.length) return empty();
    const cam = h('select', { 'aria-label': t('cams'), onchange: act(() => turn()) }, h('option', { value: '' }, t('allcam')), cams.map(c => h('option', { value: c.id }, c.name)));
    const kind = h('select', { 'aria-label': t('what'), onchange: act(() => turn()) }, h('option', { value: '' }, t('every')), KINDS.map(k => h('option', { value: k }, t(k))));
    const day = h('input', { type: 'date', 'aria-label': t('day'), onchange: act(() => turn()) }), g = h('div', { className: 'evs' }), none = h('p', { className: 'dim', hidden: true }, t('noev')), more = h('button', { hidden: true, onclick: act(() => load(true)) }, t('more'));
    let list = [], extra = false, fixing = null, round = 0; // round: an answer that comes after another choice was made is of no use
    const query = to => { const [y, m, d] = day.value.split('-').map(Number), q = new URLSearchParams({ cam: cam.value, kind: kind.value, limit: 60 }); if (y) { q.set('from', new Date(y, m - 1, d) / 1000); q.set('to', new Date(y, m - 1, d + 1) / 1000); } if (to) q.set('to', to); return q; }, get = to => api('events?' + query(to));
    const key = e => e.cam + e.id + e.kind;
    const card = e => {
      const d = new Date(e.start * 1000), [x1, y1, x2, y2] = e.box.map(v => v * 100), now = new Date(), said = e.said === 'skip' ? '' : e.said || '', k = said || e.kind;
      const say = what => act(async () => { await answer(e, what); e.said = what; fixing = null; show(); });
      return h('div', { className: 'evw' + (said === 'none' ? ' no' : '') }, h('button', { className: 'evc', onclick: () => { jump = { cam: e.cam, ts: e.start }; location.hash = 'rec'; } },
        h('div', { className: 'pic' }, e.img && h('img', { src: `/api/events/${e.cam}/${e.id}/${e.kind}?${Math.round(e.score * 100)}${e.end}`, alt: '', loading: 'lazy' }), h('i', { style: `left:${x1}%;top:${y1}%;width:${x2 - x1}%;height:${y2 - y1}%` })),
        h('div', {}, h('b', {}, t(k + '1')), ` · ${name[e.cam] || '?'}`), h('div', { className: 'dim' }, `${d.toDateString() === now.toDateString() ? '' : dated(d, { day: '2-digit', month: '2-digit' }) + ' '}${clockat(e.start)} · ${e.end - e.start}s`)),
        h('div', { className: 'say' }, said ? [h('span', { className: 'dim' }, '✓ ' + t('was')), h('button', { onclick: say('') }, t('undo'))]
          : fixing === key(e) ? [...[...KINDS, 'none'].filter(x => x !== e.kind).map(x => h('button', { onclick: say(x) }, t(x + '1'))), h('button', { className: 'dim', onclick: () => { fixing = null; show(); } }, t('cancel1'))]
            : [h('button', { onclick: say(e.kind) }, t('right')), h('button', { onclick: () => { fixing = key(e); show(); } }, t('fix'))]));
    };
    const answer = (e, said) => api(`events/${e.cam}/${e.id}/${e.kind}`, 'POST', { said });
    // what the detector is not sure of, close up
    const asks = h('div', { className: 'card asks', hidden: true });
    const ask = async () => {
      const my = round, q = await api('unsure?' + query()).catch(() => []); if (my !== round) return; asks.hidden = !q.length; if (!q.length) return;
      const row = h('div', { className: 'askr' });
      row.append(...q.map(e => {
        const [x1, y1, x2, y2] = e.box, z = Math.max(1, Math.min(6, 0.5 / Math.max(x2 - x1, y2 - y1, .01))), at = (a, b) => Math.min(0, Math.max(100 - 100 * z, 50 - (a + b) * 50 * z));
        const el = h('div', { className: 'ask' }), say = what => act(async () => { await answer(e, what); el.remove(); asks.hidden = !row.children.length; if (what !== 'skip') { toast(t('thanks')); const x = list.find(x => key(x) === key(e)); if (x) { x.said = what; show(); } } });
        el.append(h('div', { className: 'pic' }, h('img', { src: `/api/events/${e.cam}/${e.id}/${e.kind}`, alt: '', style: `position:absolute;max-width:none;width:${z * 100}%;height:${z * 100}%;left:${at(x1, x2)}%;top:${at(y1, y2)}%` }),
          h('i', { style: `left:${at(x1, x2) + x1 * 100 * z}%;top:${at(y1, y2) + y1 * 100 * z}%;width:${(x2 - x1) * 100 * z}%;height:${(y2 - y1) * 100 * z}%` })),
          h('div', { className: 'dim' }, `${name[e.cam] || '?'} · ${dated(new Date(e.start * 1000), { hour: '2-digit', minute: '2-digit', day: '2-digit', month: '2-digit' })}`),
          h('div', { className: 'say' }, [...KINDS, 'none'].map(x => h('button', { onclick: say(x) }, t(x + '1'))), h('button', { className: 'dim', onclick: say('skip') }, t('skip')))); return el;
      }));
      asks.replaceChildren(h('h2', {}, t('askt')), h('p', { className: 'dim' }, t('askh')), row); asks.hidden = false;
    };
    const show = () => { none.hidden = list.length > 0; g.replaceChildren(...list.map(card)); };
    const load = async next => { const my = next ? round : ++round, r = await get(next ? list.at(-1)?.start : 0); if (my !== round) return; const old = new Set(list.map(key)); extra = !!next; list = next ? list.concat(r.filter(e => !old.has(key(e)))) : r; more.hidden = r.length < 60; show(); };
    const turn = () => Promise.all([load(), ask()]);
    main.append(h('div', { className: 'row', style: 'margin-bottom:12px' }, cam, kind, day), asks, none, g, h('div', { className: 'row', style: 'justify-content:center;margin:12px' }, more));
    await turn(); timers.push(setInterval(async () => { if (extra || fixing || document.hidden) return; const my = round, r = await get().catch(() => 0); if (r && my === round && !extra && JSON.stringify(r) !== JSON.stringify(list)) { list = r; show(); } }, 5000));
  },
  async rec() {
    const cams = (await api('cameras')).cameras; if (!cams.length) return empty();
    const go2 = jump, d = go2 ? new Date(go2.ts * 1000) : new Date(); jump = null;
    const sel = h('select', { onchange: act(() => load(true)), 'aria-label': t('cams') }, cams.map(c => h('option', { value: c.id, selected: c.id === go2?.cam }, c.name)));
    const day = h('input', { type: 'date', value: `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`, onchange: act(() => load(true)), 'aria-label': t('day') });
    const tl = h('canvas', { id: 'tl' }), hrs = h('div', { className: 'hours' }), list = h('div', { className: 'evl' }), head = h('div', { className: 'evh' }), tip = h('div', { className: 'tip', hidden: true }), clock = h('b', {}, '--:--:--'), msg = h('span', { className: 'dim' });
    const rate = h('select', { 'aria-label': t('speed'), onchange: () => { for (const e of [v, w]) e.defaultPlaybackRate = e.playbackRate = +rate.value; } }, [0.5, 1, 2, 4, 8].map(x => h('option', { value: x, selected: x === 1 }, x + '×')));
    let segs = [], evs = [], groups = [], cur = null, a, b, z0, hr = null, was = null, lit = null, litat = null, slid = null, inside = false, rows = new Map(), made = '';
    const known = new Map(), only = new Set(), BEFORE = 4; // seconds shown before an event
    // Two players in one frame of fixed size: the one behind gets the next file ready, and the picture changes
    // only when it can be shown. Until then the last picture stays, nothing goes black and nothing jumps.
    const lay = h('div', { className: 'boxes' }), scr = h('div', { className: 'pl' }), big = whole(scr);
    // An event is one piece: it plays from its beginning and stops at its end. `goal` is the one chosen, null = moving freely through the day.
    let goal = null; const stop1 = () => { const g = groups.find(g => g.s === goal.s); if (g) goal.e = Math.max(goal.e, g.e); return goal.e + 2; };
    const over = () => goal ? now() >= stop1() - .2 || v.ended : v.ended;
    const flip = () => !v.paused ? v.pause() : over() ? play(goal ? goal.from : run()[0]) : v.play().catch(() => {}), pp = !document.fullscreenEnabled && h('button', { onclick: flip, 'aria-label': t('pp') }, '⏯');
    const player = () => {
      const e = h('video', { className: 'play back', playsInline: true, preload: 'auto' });
      e.addEventListener('click', flip); for (const n of ['play', 'pause', 'volumechange']) e.addEventListener(n, () => { if (e === v) bar(); });
      e.addEventListener('ended', () => { if (e === v && aim === null) next(); });
      e.addEventListener('timeupdate', () => { if (e !== v) return; halt(); draw(); bar(); ahead1(); });
      e.addEventListener('error', () => { if (e.seg && e === v && aim === null) hurt(); });
      return e;
    };
    let v = player(), w = player(), aim = null, job = 0;
    v.classList.remove('back'); scr.append(v, w, lay);
    // Own controls: the browser's know only the file of half a minute, people think of the whole event
    const mmss = x => { x = Math.max(0, Math.floor(x)); return `${Math.floor(x / 60)}:${pad(x % 60)}`; };
    const go = h('button', { onclick: flip, 'aria-label': t('pp') }), quiet = h('button', { onclick: () => { v.muted = !v.muted; bar(); }, 'aria-label': t('snd') }), long = h('span', {}), slip = h('input', { type: 'range', min: 0, max: 1000, value: 0, 'aria-label': t('time'), oninput: () => { const [p, q] = reach(); aimed = p + (q - p) * slip.value / 1000; bar(); }, onchange: () => { if (aimed !== null) { const x = aimed; aimed = null; play(goal ? Math.min(x, stop1() - .3) : x); } } });
    let aimed = null; const ctl = h('div', { className: 'ctl' }, go, long, slip, quiet); scr.append(ctl);
    const joined = (p, n) => n.s - p.e < 5; // recorded without a pause
    const run = () => { // the files that follow each other around this one, unless that is half the day
      let i = segs.findIndex(s => s.s === cur.s), k = i; if (i < 0) return [cur.s, cur.e];
      while (i > 0 && joined(segs[i - 1], segs[i]) && segs[k].e - segs[i].s < 900) i--; while (k < segs.length - 1 && joined(segs[k], segs[k + 1]) && segs[k].e - segs[i].s < 900) k++;
      return segs[k].e - segs[i].s < 900 ? [segs[i].s, segs[k].e] : [cur.s, cur.e];
    };
    const reach = () => { // from where to where the slider goes
      const n = now(); if (n === null) return [0, 1]; const [p, q] = goal ? [goal.from, stop1()] : cur ? run() : [n, n + 1]; return [Math.min(p, n), goal ? q : Math.max(q, n)];
    };
    const halt = () => { if (goal && aim === null && cur && !v.paused && now() >= stop1()) v.pause(); };
    const bar = () => {
      const [p, q] = reach(), n = goal ? Math.min(q, aimed ?? now() ?? q) : aimed ?? now(); go.textContent = v.paused && aim === null ? '▶' : '❚❚'; quiet.textContent = v.muted ? '🔇' : '🔊'; ctl.classList.toggle('stay', v.paused && aim === null); ctl.hidden = !cur && aim === null;
      if (n !== null) { long.textContent = `${mmss(n - p)} / ${mmss(q - p)}`; if (aimed === null) slip.value = Math.round((n - p) / (q - p) * 1000); }
    };
    if (pp) scr.append(h('button', { className: 'out', onclick: () => big.click() }, t('small')));
    const empty1 = e => { e.seg = e.trail = null; if (e.hasAttribute('src')) { e.removeAttribute('src'); e.load(); } };
    leave.push(() => { job++; empty1(v); empty1(w); });
    // iPhones let a player start by itself only after it was touched once: both are, with the first tap
    addEventListener('click', () => { for (const e of [v, w]) if (!e.hasAttribute('src')) e.load(); }, { once: true, capture: true });
    const now = () => aim ?? (cur ? cur.s + v.currentTime : null);
    const fill1 = (e, s, off) => {
      e.seg = s; e.trail = null; e.src = `/api/rec/${sel.value}/${s.s}`; e.playbackRate = +rate.value; const cam = sel.value;
      api(`boxes/${cam}/${s.s}`).then(r => { if (e.seg === s) e.trail = r; }).catch(() => {});
      if (off > 1) e.addEventListener('loadedmetadata', () => { if (e.seg === s) e.currentTime = off; }, { once: true });
    };
    const fit = e => e.error || e.readyState >= 1 && !e.videoWidth || !e.seeking && e.readyState >= 3;
    const ready = (e, since) => new Promise(done => {
      if (fit(e)) { if (!since || e.readyState === 4 || e.error || !e.videoWidth) return done(); }
      let kick = false;
      const look = setInterval(() => { const ms = Date.now() - since;
        if (ms > 150 && !fit(e) && e.networkState === 1) { // iPhones and data savers fetch only the beginning until it plays: start it unseen, without sound
          if (!kick) { kick = true; const m = e.muted; e.muted = true; e.play().catch(() => {}); e.addEventListener('playing', () => { if (e !== v) { e.pause(); e.muted = m; } }, { once: true }); }
          else if (ms > 2500) { clearInterval(look); return done(); } // then it is shown as it is
        }
        if (fit(e) && (kick || e.readyState === 4 || e.error || !e.videoWidth || ms > 1200) || ms > 20000) { clearInterval(look); done(); } }, 40); // some seconds in hand rather than stopping again at once
    });
    const show1 = s => { // the one behind comes to the front
      const old = v; v = w; w = old; aim = null; scr.classList.remove('load'); cur = s;
      v.muted = old.muted; v.volume = old.volume; v.playbackRate = +rate.value; v.classList.remove('back'); old.classList.add('back'); old.pause(); seen1 = null;
      msg.textContent = v.error ? t('fail') : v.videoWidth ? '' : t('h265');
      v.play().catch(x => { if (x.name === 'NotAllowedError' && started) { v.muted = true; v.play().catch(() => {}); } }).then(() => { if (!v.paused) started = true; bar(); }); draw(); bar(); // without sound rather than not at all
    };
    let started = false, seen1 = null;
    // A damaged spot in a recording stops the browser for good. The rest is fine: go on a little later, further each time.
    const LEAPS = [.7, 1.5, 3, 5, 8, 12]; let sore = { s: 0, at: 0, n: 0 };
    const past1 = (s, at) => { // where to try next, null = give up on this file
      if (sore.s !== s.s || at > sore.at + 1) sore = { s: s.s, at, n: 0 };
      const to = sore.n < LEAPS.length ? sore.at + LEAPS[sore.n++] : Infinity; return to < s.e - s.s - .5 ? to : null;
    };
    const hurt = () => {
      if (!cur || !v.seg) return; const s = cur, at = v.currentTime;
      if (v.error?.code === 4 && !v.videoWidth) { msg.textContent = t('fail'); return; } // nothing of it can be shown
      const to = past1(s, at); if (to !== null) open(s, to); else if (at > .5 || sore.n) next(); else msg.textContent = t('fail');
    };
    const open = async (s, off) => {
      if (cur?.s === s.s && aim === null && !v.error) { if (v.duration && off >= v.duration) return next(); v.currentTime = off; v.play().catch(() => {}); return draw(); }
      const my = ++job, first = !v.seg; aim = s.s + off; v.pause(); draw(); bar();
      const slow = setTimeout(() => { if (my === job) scr.classList.add('load'); }, first ? 0 : 500);
      if (w.seg?.s !== s.s || w.error) fill1(w, s, off); else if (Math.abs(w.currentTime - off) > .5) { if (w.readyState) w.currentTime = off; else fill1(w, s, off); }
      if (!(off < 1 && fit(w))) await ready(w, Date.now());
      clearTimeout(slow); if (my !== job) return;
      if (w.error && w.error.code !== 4) { const to = past1(s, off); if (to !== null) return open(s, to); }
      show1(s);
    };
    const on1 = (p, n) => goal ? n.s < stop1() : joined(p, n); // does the playback go on into it?
    // the following file is fetched before it is needed
    const ahead1 = () => { if (aim !== null || !cur || !(v.duration - v.currentTime < 12 * Math.max(1, v.playbackRate))) return; const n = segs.find(s => s.s > cur.s); if (n && on1(cur, n) && w.seg?.s !== n.s) fill1(w, n, 0); };
    // the end of a file is known only by when it was closed, often a little after the next one began: where two overlap, the later one counts
    const play = ts => { if (goal && !(ts >= goal.from - .5 && ts < stop1())) goal = null; const s = segs.findLast(s => ts >= s.s && ts < s.e) || segs.find(s => s.s >= ts); if (s) open(s, Math.max(0, ts - s.s)); return s && Math.max(ts, s.s); };
    const step = d => { if (now() !== null) play(goal ? Math.min(stop1() - .3, Math.max(goal.from, now() + d)) : now() + d); };
    // on to the following file, never back into the same one; at the end of the event, and where nothing was recorded, it stops
    const next = async () => {
      const at = cur, find = () => segs.find(s => s.s > at.s); if (!at) return;
      if (!find()) await load(false).catch(() => {});
      const n = find(); if (cur?.s !== at.s) return;
      if (n && on1(at, n)) open(n, 0); else { v.pause(); if (!v.ended && v.duration) v.currentTime = v.duration; }
    };
    // boxes of the recording: known for single moments, in between they glide
    const at1 = (trail, T) => {
      const R = trail.rows, all = []; let lo = 0, hi = R.length; while (lo < hi) { const m = lo + hi >> 1; if (R[m][0] <= T) lo = m + 1; else hi = m; }
      const p = R[lo - 1], n = R[lo], m = R[lo + 1];
      // somebody found in a moment, and walking: was already there a little earlier, further back on the same way
      if (n && m && n[0] - T < 1.3 && m[0] - n[0] < 1.5) for (const y of n[1]) {
        const z = !p?.[1].some(q => q[0] === y[0]) && m[1].find(q => q[0] === y[0]); if (!z) continue;
        const k = (n[0] - T) / Math.max(.1, m[0] - n[0]), dx = (z[3] + z[5] - y[3] - y[5]) / 2, dy = (z[4] + z[6] - y[4] - y[6]) / 2, x = (y[3] + y[5]) / 2 - dx * k, u = (y[4] + y[6]) / 2 - dy * k;
        if (Math.hypot(dx, dy) < .1 * (y[6] - y[4]) || Math.hypot(dx, dy) * k > 1.5 * (y[6] - y[4]) || x < 0 || x > 1000 || u < 0 || u > 1000) continue;
        all.push([y[0], y[1], 1, y[3] - dx * k, y[4] - dy * k, y[5] - dx * k, y[6] - dy * k]);
      }
      if (!p || T - p[0] >= 13) return all;
      for (const x of p[1]) {
        const dt = T - p[0], y = n && n[0] - p[0] < 4 && n[1].find(q => q[0] === x[0]); let r = x.slice(3);
        if (y) r = r.map((c, i) => c + (y[3 + i] - c) * dt / (n[0] - p[0]));
        else if (x[2]) { // moving, and not found again: a little further the same way, then it goes
          if (dt > .7) continue; const o = R[lo - 2], z = o && p[0] - o[0] < 1.5 && o[1].find(q => q[0] === x[0]);
          if (z) { const k = dt / (p[0] - o[0]), dx = (x[3] + x[5] - z[3] - z[5]) / 2 * k, dy = (x[4] + x[6] - z[4] - z[6]) / 2 * k; r = r.map((c, i) => c + (i % 2 ? dy : dx)); }
        }
        all.push([x[0], x[1], x[2], ...r]);
      }
      return all;
    };
    // Detection watches another stream than the one recorded, and every camera sends the two at its own pace. How much
    // later the boxes are is learned from the picture itself: the shift that puts them on what moves.
    const LAGS = Array.from({ length: 19 }, (_, i) => i / 10), GW = 96, GH = 54, pad1 = h('canvas', { width: GW, height: GH }), pen = pad1.getContext('2d', { willReadFrequently: true });
    let lags = null, lagof = null;
    const lag = () => {
      if (lagof !== sel.value) { lagof = sel.value; let o = null; try { o = JSON.parse(localStorage['lag:' + lagof]); } catch {} lags = o?.w?.length === LAGS.length ? { w: o.w.map(x => x / 2), n: Math.min(o.n, 20), v: o.v } : { w: LAGS.map(() => 0), n: 0, v: LOOK }; }
      return lags.v;
    };
    const learn = () => {
      const T = v.currentTime; if (v.paused || v.seeking || v.playbackRate > 2 || seen1 && T > seen1.T && T - seen1.T < .12) return;
      if (!LAGS.some((l, i) => i % 3 === 0 && at1(v.trail, v.trail.start + T + l).some(x => x[2]))) { seen1 = null; return; }
      pen.drawImage(v, 0, 0, GW, GH); const d = pen.getImageData(0, 0, GW, GH).data, g = new Uint8Array(GW * GH); for (let i = 0; i < g.length; i++) g[i] = (d[i * 4] + 2 * d[i * 4 + 1] + d[i * 4 + 2]) >> 2;
      const o = seen1; seen1 = { T, g }; if (!o || T <= o.T || T - o.T > .5) return;
      const hot = []; for (let i = 0; i < g.length; i++) if (Math.abs(g[i] - o.g[i]) > 10) hot.push([(i % GW + .5) / GW * 1000, (Math.floor(i / GW) + .5) / GH * 1000]);
      if (hot.length < 3 || hot.length > g.length * .2) return;
      const got = LAGS.map(l => { const B = at1(v.trail, v.trail.start + (T + o.T) / 2 + l).filter(x => x[2]); if (!B.length) return 0;
        const size = B.reduce((s, b) => s + (b[5] - b[3]) * (b[6] - b[4]) / 1e6, 0); return hot.filter(([x, y]) => B.some(b => x > b[3] && x < b[5] && y > b[4] && y < b[6])).length / hot.length - size; });
      if (Math.max(...got) - Math.min(...got) < .1) return; // slow things say nothing about it
      lags.w = lags.w.map((x, i) => x * .985 + got[i]); lags.n++;
      const m = Math.max(...lags.w), k = lags.w.indexOf(m), mean = lags.w.reduce((x, y) => x + y) / LAGS.length;
      if (lags.n >= 8 && m > 0 && m - mean > .15 * m) { const near = lags.w.map((x, i) => [LAGS[i], x - m * .9]).filter(x => x[1] > 0), q = near.reduce((s, x) => s + x[1], 0); lags.v += ((q ? near.reduce((s, x) => s + x[0] * x[1], 0) / q : LAGS[k]) - lags.v) * .3; if (lags.n % 10 === 0) localStorage['lag:' + lagof] = JSON.stringify(lags); }
    };
    let frame = 0;
    const paint = () => {
      frame = requestAnimationFrame(paint); halt(); let all = [];
      if (v.trail && cur && v.videoWidth) { all = at1(v.trail, v.trail.start + v.currentTime + lag()).map(x => [x[0], t(KINDS[x[1]] + '1'), x[2] ? 'go' : '', ...x.slice(3)]); learn(); }
      if (all.length || lay.firstChild) place(scr, lay, v, all);
    };
    paint(); leave.push(() => cancelAnimationFrame(frame));
    // ---------- the day: 24 columns, one hour in detail, and the list
    const hm = s => new Date(s * 1000).toTimeString().slice(0, 5), hourOf = s => Math.min(Math.round((b - a) / 3600) - 1, Math.max(0, Math.floor((s - a) / 3600))), shown = e => !only.size || only.has(e.kind);
    const lasts = n => n < 60 ? n + 's' : `${Math.floor(n / 60)}:${pad(n % 60)}`, names = g => KINDS.filter(k => g.kinds.has(k)).map(k => t(k + '1')).join(' + ');
    const chips = KINDS.map(k => h('button', { className: 'chip k-' + k, onclick: () => { only.has(k) ? only.delete(k) : only.add(k); build(); } }));
    // what happens within half a minute is one entry, but on a busy street an entry ends after two minutes
    const build = () => {
      groups = [];
      for (const e of evs) if (shown(e)) {
        let g = groups.at(-1);
        if (!g || e.start - g.e >= 30 || Math.max(e.end, g.e) - g.s > 120) groups.push(g = { s: e.start, e: e.end, kinds: new Set(), top: null });
        g.e = Math.max(g.e, e.end); g.kinds.add(e.kind);
        const worth = e => (e.img ? 10 : 0) + (e.kind === 'person' ? 2 : 0) + e.score; if (!g.top || worth(e) > worth(g.top)) g.top = e;
      }
      let i = 0; for (const g of groups) { while (i < segs.length && segs[i].e <= g.s) i++; g.rec = i < segs.length && segs[i].s < g.e + 1; }
      chips.forEach((c, i) => { const k = KINDS[i]; c.textContent = t(k + '1'); c.disabled = !only.has(k) && !evs.some(e => e.kind === k); c.classList.toggle('on', only.has(k)); c.classList.toggle('no', only.size > 0 && !only.has(k)); c.setAttribute('aria-pressed', only.has(k)); });
      hours(); fill(); draw();
    };
    const hours = () => {
      const n = Math.round((b - a) / 3600), per = Array.from({ length: n }, () => ({})), sum = o => Object.values(o).reduce((x, y) => x + y, 0), rec = new Set();
      for (const e of evs) if (shown(e)) { const o = per[hourOf(e.start)]; o[e.kind] = (o[e.kind] || 0) + 1; }
      for (const s of segs) for (let k = hourOf(s.s); k <= hourOf(s.e - 1); k++) rec.add(k);
      const most = Math.max(1, ...per.map(sum));
      hrs.replaceChildren(...per.map((o, i) => { const c = sum(o), from = hm(a + i * 3600), name = `${from}–${hm(a + i * 3600 + 3600)}: ${put('evn', c)}`;
        // a root scale: one lonely event at night must stay visible beside the rush hour
        return h('button', { title: name, 'aria-label': name, 'aria-pressed': hr === i, className: (hr === i ? 'on' : '') + (rec.has(i) ? ' rec' : ''), onclick: () => { hr = hr === i ? null : i; slid = hr === null ? null : a + i * 3600; hours(); fill(); draw(); list.scrollTop = 0; } },
          h('span', { className: 'col' }, h('span', { style: `height:${c ? Math.max(10, 100 * Math.sqrt(c / most)) : 0}%` }, KINDS.filter(k => o[k]).map(k => h('i', { className: 'k-' + k, style: `flex:${o[k]}` })))), h('small', {}, String(+from.slice(0, 2)))); }));
    };
    const photo = (e, wide) => { // the part of the picture around the object
      if (!e?.img) return h('span', { className: 'ph' });
      const [x1, y1, x2, y2] = e.box, z = Math.min(3, Math.max(1, .6 / Math.max(x2 - x1, y2 - y1, .01))), at = (p, q) => Math.min(0, Math.max(1 - z, .5 - z * (p + q) / 2)) * 100;
      return h('span', { className: 'ph' }, h('img', { src: `/api/events/${e.cam}/${e.id}/${e.src}?${Math.round(e.score * 100)}${e.end}`, alt: '', loading: wide ? 'eager' : 'lazy', style: `width:${z * 100}%;height:${z * 100}%;left:${at(x1, x2)}%;top:${at(y1, y2)}%` }));
    };
    const rest = h('div', { className: 'rest' }), PAGE = 60, sign = g => [g.s, g.e, g.rec, names(g), g.top.id + g.top.kind + g.top.score].join(); let view = [], drawn = 0, last = null, scope = '', eye = null;
    const fill = () => {
      const mine = hr === null ? groups.slice() : groups.filter(g => hourOf(g.s) === hr);
      head.replaceChildren(h('b', {}, `${hr === null ? t('all') : hm(a + hr * 3600) + '–' + hm(a + hr * 3600 + 3600)} · ${put('evg', mine.length)}`), ...hr === null ? [] : [h('button', { onclick: () => { hr = null; hours(); fill(); draw(); } }, t('all'))]);
      const all = hr + '|' + lang + mine.map(sign).join(';'); if (all === made) return; made = all;
      // new entries come in at the top: what is being looked at must not move away
      const own = getComputedStyle(list).overflowY === 'auto', edge = own ? list.getBoundingClientRect().top : scr.getBoundingClientRect().bottom, far = own ? list.scrollTop > 0 : scrollY > 0 && list.getBoundingClientRect().top < edge, mark = far && [...rows.values()].find(r => r.el.isConnected && r.el.getBoundingClientRect().top >= edge), y = mark && mark.el.getBoundingClientRect().top;
      const old = rows, asked = hr + [...only].join() + a + sel.value; if (asked !== scope) { scope = asked; drawn = 0; }
      view = mine.reverse(); rows = new Map(); lit = null; last = null; const n = Math.max(PAGE, drawn); drawn = 0; list.replaceChildren(rest);
      if (!view.length) rest.before(h('p', { className: 'dim' }, t(only.size || hr !== null ? 'noevh' : 'noevd')));
      grow(n, old);
      eye?.disconnect(); eye = new IntersectionObserver(x => { if (x.at(-1).isIntersecting && drawn < view.length) { grow(PAGE); eye.unobserve(rest); eye.observe(rest); } }, { root: own ? list : null, rootMargin: '500px' }); eye.observe(rest);
      const m = mark && [...rows.values()].find(r => r.el === mark.el || r.g.s === mark.g.s); if (m) { const d = m.el.getBoundingClientRect().top - y; own ? list.scrollTop += d : scrollBy(0, d); }
    };
    // only what can be seen soon becomes part of the page, so a day with thousands of events stays light on phones
    const grow = (n, old) => {
      const out = [];
      for (const g of view.slice(drawn, drawn + n)) {
        const k = hourOf(g.s); if (hr === null && k !== last) { out.push(h('div', { className: 'hh' }, hm(a + k * 3600))); last = k; }
        const was = old?.get(g.s), q = sign(g), el = was?.q === q ? was.el : h('button', { className: 'evr' + (g.rec ? '' : ' no'), onclick: act(() => leap(rows.get(g.s).g)) }, photo(g.top),
          h('span', {}, h('b', {}, clockat(g.s)), h('span', { className: 'tags' }, KINDS.filter(k => g.kinds.has(k)).map(k => h('i', { className: 'k-' + k }, t(k + '1')))), h('small', {}, g.rec ? lasts(g.e - g.s) : t('norec1'))));
        el.classList.remove('on'); rows.set(g.s, { g, q, el }); out.push(el);
      }
      drawn = Math.min(view.length, drawn + n); rest.before(...out);
    };
    leave.push(() => eye?.disconnect());
    // bring the entry into sight, also one far down that is not part of the page yet
    const reveal = (g, again = 2) => {
      const i = view.indexOf(g); if (!g || i < 0 || getComputedStyle(list).overflowY !== 'auto') return; // on phones the list lies below the video: the page stays where it is
      if (i >= drawn) grow(i + 20 - drawn); const p = rows.get(g.s).el.getBoundingClientRect(), q = list.getBoundingClientRect();
      if (p.top < q.top + 30 || p.bottom > q.bottom) list.scrollTop += p.top - q.top - (q.height - p.height) / 2;
      if (again) requestAnimationFrame(() => reveal(g, again - 1)); // rows get their true height only once they are seen
    };
    let came = null;
    const leap = async (g, ts = g.s) => {
      if (!g.rec) { await load(false); g = groups.find(x => x.s === g.s) || g; if (!g.rec) return toast(t('norec1')); }
      if (hr !== null && hourOf(g.s) !== hr) { hr = hourOf(g.s); hours(); fill(); }
      if (slid !== null && (g.s < slid || g.s >= slid + 3600)) slid = null;
      reveal(g); came = g; const has = x => segs.some(s => x >= s.s && x < s.e), from = [g.s - BEFORE, g.s].find(x => x >= a && has(x)) ?? Math.max(g.s, segs.find(s => s.e > g.s)?.s ?? g.s);
      goal = { s: g.s, e: g.e, from }; play(ts > g.s ? Math.max(from, ts - BEFORE) : from);
      const q = scr.getBoundingClientRect(); if (q.bottom < q.height / 2 || q.top < 0 && getComputedStyle(scr).position !== 'sticky') scr.scrollIntoView({ block: 'end' }); // a phone on its side
    };
    const hop = d => {
      const n = now() ?? (d > 0 ? a : b), can = groups.filter(g => g.rec), i = came && n >= came.s - BEFORE - 1 && n <= came.e + 3 ? can.findIndex(g => g.s === came.s) : -1; // playing may have begun in the middle of it
      const g = i >= 0 ? can[i + d] : d > 0 ? can.find(g => g.s - BEFORE > n + 1) : can.findLast(g => g.s - BEFORE < n - 5); g ? leap(g) : toast(t('noevm'));
    };
    const draw = () => {
      if (!tl.isConnected) return;
      const n = now(), at = n === null ? null : hourOf(n);
      if (hr !== null && was === hr && at !== null && at !== was) { hr = at; slid = null; hours(); fill(); } was = at; // playing on into the next hour
      const D = devicePixelRatio, lanes = KINDS.filter(k => only.size ? only.has(k) : evs.some(e => e.kind === k)), top = 18, lane = 12, high = top + Math.max(1, lanes.length) * lane + 4; tl.style.height = high + 'px';
      const w = tl.width = tl.clientWidth * D, H = tl.height = high * D, x = tl.getContext('2d'); 
      // where it was dragged to stays, until the playback runs out of it
      if (slid !== null && n !== null) { const y = n >= slid && n < slid + 3600; if (inside && !y) slid = null; inside = y; }
      z0 = slid ?? a + (hr ?? at ?? hourOf(segs.at(-1)?.e ?? a)) * 3600; const X = s => (s - z0) / 3600 * w;
      x.fillStyle = '#17492c'; for (const s of segs) if (s.e > z0 && s.s < z0 + 3600) x.fillRect(X(s.s), top * D, Math.max(1, X(s.e) - X(s.s) + 1), H);
      x.fillStyle = '#101418'; lanes.forEach((_, i) => i && x.fillRect(0, (top + i * lane) * D, w, D));
      x.font = `${11 * D}px system-ui`; const step = tl.clientWidth < 600 ? 900 : 600;
      for (let s = a + Math.floor((z0 - a) / step) * step; s < z0 + 3600; s += step) { x.fillStyle = '#9aa7b4'; x.fillText(hm(s), X(s) + 4 * D, 13 * D); x.fillStyle = '#9aa7b455'; x.fillRect(X(s), 0, D, H); }
      for (const e of evs) if (e.end > z0 && e.start < z0 + 3600 && shown(e)) { x.fillStyle = COLOR[e.kind]; x.fillRect(X(e.start), (top + lanes.indexOf(e.kind) * lane + 2) * D, Math.max(3 * D, X(e.end) - X(e.start) - D), (lane - 3) * D); }
      if (n !== null) { x.fillStyle = '#fff'; x.fillRect(X(n) - D, 0, 2 * D, H); clock.textContent = clockat(n); }
      [...hrs.children].forEach((c, i) => { c.classList.toggle('at', i === at); c.classList.toggle('see', slid !== null && i === hourOf(slid + 1800)); });
      const g = n !== null && groups.findLast(g => g.s - BEFORE - 1 <= n && n <= g.e + 2), el = g ? rows.get(g.s)?.el : null; // an entry further down is not there yet
      if (el !== lit) { lit?.classList.remove('on'); el?.classList.add('on'); lit = el; }
      if (el && !v.paused && litat !== g.s) { litat = g.s; // only when the playback comes to another entry: a list drawn anew stays where it was
        if (getComputedStyle(list).overflowY === 'auto' && !list.matches(':hover')) { const p = el.getBoundingClientRect(), q = list.getBoundingClientRect(); if (p.top < q.top + 30 || p.bottom > q.bottom) list.scrollTop += p.top - q.top - q.height / 3; } }
    };
    // pointing at the hour shows what happened there, letting go plays it
    const when = e => { const q = tl.getBoundingClientRect(); return z0 + Math.min(1, Math.max(0, (e.clientX - q.left) / q.width)) * 3600; };
    let tipped = null;
    const peek = e => {
      const s = when(e), q = tl.getBoundingClientRect(), near = groups.filter(g => g.s - 20 < s && g.e + 20 > s).sort((x, y) => Math.abs(x.s - s) - Math.abs(y.s - s))[0], key = near?.top.id + '' + near?.top.kind;
      if (tip.hidden || key !== tipped) { tip.replaceChildren(...near ? [photo(near.top, true)] : [], h('b')); tipped = key; }
      tip.lastChild.textContent = clockat(s) + (near ? ' · ' + names(near) : ''); tip.hidden = false;
      tip.style.left = Math.min(q.width - tip.offsetWidth, Math.max(0, e.clientX - q.left - tip.offsetWidth / 2)) + 'px';
    };
    // dragging moves through the day, a click plays
    let held = null, moved = false, later = 0;
    const slide = to => { slid = Math.max(a, Math.min(b - 3600, to)); inside = false; draw(); clearTimeout(later); later = setTimeout(settled, 250); };
    const settled = () => { // the list follows
      if (held || slid === null || !tl.isConnected) return; const mid = slid + 1800, k = hourOf(mid);
      if (hr !== null && k !== hr) { hr = k; was = null; hours(); fill(); } reveal(nearest(mid));
    };
    const nearest = s => { const far = g => Math.max(g.s - s, s - g.e, 0); return view.length ? view.reduce((x, y) => far(y) < far(x) ? y : x) : null; };
    tl.addEventListener('pointerdown', e => { if (e.button) return; held = { x: e.clientX, z: z0 }; moved = false; });
    tl.addEventListener('pointermove', e => {
      if (!held) return e.pointerType === 'mouse' && peek(e);
      const d = e.clientX - held.x; if (!moved && Math.abs(d) < 6) return;
      if (!moved) { moved = true; tl.setPointerCapture(e.pointerId); tl.classList.add('drag'); tip.hidden = true; }
      slide(held.z - d / tl.clientWidth * 3600);
    });
    const drop = () => { if (!held) return; held = null; tl.classList.remove('drag'); if (moved) settled(); };
    tl.addEventListener('pointerup', drop); tl.addEventListener('pointercancel', drop); tl.addEventListener('pointerleave', () => { tip.hidden = true; if (!moved) held = null; });
    tl.addEventListener('wheel', e => { if (Math.abs(e.deltaX) <= Math.abs(e.deltaY)) return; e.preventDefault(); tip.hidden = true; slide(z0 + e.deltaX / tl.clientWidth * 3600); }, { passive: false }); // two fingers on a trackpad
    tl.addEventListener('click', e => { if (moved) { moved = false; return; } goal = null; const s = play(when(e)); if (s) { if (slid !== null && (s < slid || s >= slid + 3600)) slid = null; draw(); const g = nearest(s); if (g) reveal(g); } });
    addEventListener('resize', draw); leave.push(() => removeEventListener('resize', draw));
    let first = true, round = 0;
    const load = async fresh => {
      const [y, m, dd] = day.value.split('-').map(Number); if (!y) return;
      const my = fresh ? ++round : round, A = new Date(y, m - 1, dd) / 1000, B = new Date(y, m - 1, dd + 1) / 1000, since = fresh || !evs.length ? A : Math.max(A, evs.at(-1).start - 900); // later only what can still change
      const [S, E] = await Promise.all([api(`rec/${sel.value}?from=${A}&to=${B}`), api(`events?cam=${sel.value}&from=${since}&to=${B}&limit=20000&brief=1`)]); if (my !== round) return; // another camera or day was chosen meanwhile
      if (fresh) known.clear(); a = A; b = B; segs = S; for (const [id, k, long, count, score, img, x1, y1, x2, y2, src] of E) if (KINDS[k]) { const start = Math.floor(id / 1000), box = [x1, y1, x2, y2]; known.set(id + KINDS[src], { id, cam: sel.value, kind: KINDS[k], src: KINDS[src], start, end: start + long, count, score: score / 100, img, box: box.map(v => v / 1000) }); } evs = [...known.values()].sort((p, q) => p.start - q.start || p.id - q.id);
      const sent = fresh && first && go2; if (fresh) { hr = was = slid = null; cur = goal = came = null; job++; aim = null; empty1(v); empty1(w); scr.classList.remove('load'); clock.textContent = '--:--:--'; msg.textContent = segs.length ? '' : t('norec'); if (segs.length && !sent) play(Math.max(segs[0].s, segs.at(-1).e - 60)); first = false; list.scrollTop = 0; }
      else if (cur) cur = segs.find(s => s.s === cur.s) || cur;
      build(); if (sent) { const g = groups.findLast(g => g.s <= go2.ts); g && g.e >= go2.ts ? await leap(g, go2.ts) : play(go2.ts - BEFORE); }
    };
    main.append(h('div', { className: 'row', style: 'margin-bottom:10px' }, sel, day, clock, msg, h('span', { style: 'flex:1' }), h('div', { className: 'chips' }, chips)),
      h('div', { className: 'recs' }, h('div', { className: 'recl' }, scr, hrs, h('div', { className: 'tlw' }, tl, tip), h('div', { className: 'row' },
        h('button', { onclick: () => hop(-1) }, t('evp')), h('button', { onclick: () => hop(1) }, t('evx')), h('button', { onclick: () => step(-10) }, '−10s'), h('button', { onclick: () => step(10) }, '+10s'), pp, rate, big,
        h('button', { onclick: () => { if (cur) h('a', { href: `/api/rec/${sel.value}/${cur.s}?download`, download: '' }).click(); } }, t('dl')))), h('div', { className: 'recr' }, h('div', { className: 'recb' }, head, list))));
    await load(true); timers.push(setInterval(() => load(false).catch(() => {}), 30000));
  },
  async cams() {
    const box = h('div'), warn = h('p', { className: 'warn', hidden: true }, t('engine')); main.append(h('div', { className: 'row', style: 'margin-bottom:12px' }, h('button', { className: 'go', onclick: () => seek() }, t('seek')), h('button', { onclick: () => form() }, t('add'))), warn, box);
    const draw = async () => {
      const r = await api('cameras'); warn.hidden = r.engine; if (!r.cameras.length) return box.replaceChildren(h('p', { className: 'dim' }, t('none')));
      box.replaceChildren(...r.cameras.map(c => { const s = !c.enabled ? 'off' : c.online ? 'online' : c.record ? 'offline' : 'ondemand';
        return h('div', { className: 'card' }, h('div', { className: 'row' }, h('b', {}, c.name), h('span', {}, h('i', { className: 'dot ' + (s === 'online' ? 'ok' : s === 'offline' ? '' : 'off') }), t(s)), h('span', { className: 'dim' }, [cname(c), c.record && c.enabled && `${t('m_' + c.mode)}, ${limit(c)}`, c.used && `${t('uses')} ${size(c.used)}`].filter(Boolean).join(' · ')), h('span', { style: 'flex:1' }),
          h('button', { onclick: () => form(c) }, t('edit')), h('button', { className: 'del', onclick: act(async () => { if (!confirm(`${t('askdel')} (${c.name})`)) return; await api(`cameras/${c.id}?recordings=${confirm(t('askrec'))}`, 'DELETE'); await draw(); }) }, t('del'))),
          h('div', { className: 'dim url' }, c.url), c.enabled && c.detect && h('div', { className: 'dim' }, `${t('det')}: ${c.kinds.map(t).join(', ') || '–'}${c.ai ? '' : ' · ' + t('aioff')}`), c.taught && h('div', { className: 'row dim' }, t('taught'), h('button', { className: 'small', onclick: act(async () => { if (!confirm(`${c.name}\n\n${t('forget1')}`)) return; await api('taught/' + c.id, 'DELETE'); toast(t('saved')); await draw(); }) }, t('forget'))), c.enabled && c.detect && !c.sub_url && h('div', { className: 'warn' }, t('nosub')), c.enabled && c.push != null && h('div', { className: 'dim' }, t(c.push ? 'push1' : 'push0')), c.enabled && c.blind && h('div', { className: 'err' }, t('blind')), c.enabled && c.record && c.away && h('div', { className: 'err' }, t('away') + (c.dir || '')), s === 'offline' && c.error && h('div', { className: 'err' }, c.error)); }));
    };
    await draw(); timers.push(setInterval(() => draw().catch(() => {}), 4000));
  },
  async set() {
    const eng = (await api('cameras').catch(() => null))?.ai;
    const s = await api('settings'), st = await api('storage'), mx = num(s.max_gb, 0), mn = num(s.min_free_gb, 1), o = pwd('current-password'), n = pwd('new-password');
    const po = num(s.port, 1024); po.max = 65528;
    const ld = h('select', { onchange: act(() => keep({ load: +ld.value })) }, [1, 2, 3].map(x => h('option', { value: x, selected: x === s.load }, t('l' + x))));
    const gp = h('select', { onchange: act(() => keep({ gpu: gp.value === '1' })) }, [1, 0].map(x => h('option', { value: x, selected: !!x === s.gpu }, t('gpu' + x))));
    const pl = placer(st, st.dir, t('pkgdir'), st.home, () => { const on = pl.get() !== st.dir; br.hidden = !on; }), bc = h('input', { type: 'checkbox', checked: true }), br = h('div', { hidden: true }, h('label', { className: 'ck' }, bc, t('bring')), h('div', { className: 'dim' }, t('bring0')));
    const own = st.cams.filter(c => c.dir), left = st.cams.reduce((a, c) => a + c.left, 0), names = l => l.map(c => '• ' + c.name).join('\n'), mv = h('p', { className: 'warn' }), lost = st.cams.find(c => c.away);
    const prog = (n, full) => { mv.hidden = !n; mv.textContent = full ? t('halted') : put('moving1', size(n)); }; prog(left, st.full);
    if (left) timers.push(setInterval(async () => { const x = await api('storage').catch(() => null); if (x) prog(x.cams.reduce((a, c) => a + c.left, 0), x.full); }, 10000));
    const used = st.volumes.filter(v => st.cams.some(c => c.on[v.at] || under(c.at, v.at)) || under(st.dir || st.home, v.at));
    const store = act(async () => {
      const q = +mx.value, body = { max_gb: q, min_free_gb: +mn.value }, high = q ? st.cams.filter(c => c.max_gb > q) : [], d = pl.get();
      if (high.length) { if (!confirm(`${put('lowerq', q)}\n${names(high)}`)) return; body.lower = true; }
      if (q && st.used > q * GB && !confirm(put('shrinkq', size(st.used - q * GB)))) return;
      if (d !== st.dir) { if (st.cams.length && !confirm(`${t('alldir')}\n${d || st.home}\n\n${names(st.cams)}`)) return; body.dir = d; body.bring = bc.checked; }
      await keep(body); go();
    });
    const lf = h('input', { type: 'file', accept: '.json,application/json', hidden: true, onchange: act(async () => {
      const f = lf.files[0]; lf.value = ''; if (!f) return; let j; try { j = JSON.parse((await f.text()).replace(/^\uFEFF/, '')); } catch { throw Error(t('e_bad_lang')); }
      if (!j || typeof j !== 'object' || Array.isArray(j)) throw Error(t('e_bad_lang'));
      const r = await api('lang', 'PUT', j); localStorage.lang = r.code; await speak(); await go(); toast(put('langok', r.took) + (r.odd.length ? '. ' + t('langodd') + r.odd.slice(0, 8).join(', ') : ''));
    }) });
    main.append(h('div', { className: 'card' }, h('h2', {}, t('disk')), h('p', {}, `${t('used')}: ${size(st.used)}`), used.map(v => h('div', { className: 'dim' }, `${volname(v)}: ${freeof(v)}`)), s.space_low && h('p', { className: 'warn' }, t('low')), lost && h('p', { className: 'err' }, t('away') + lost.at), mv,
      h('form', { style: 'margin-top:12px', onsubmit: store }, h('fieldset', {}, h('legend', {}, t('defdir')), pl.el, br, own.length > 0 && h('div', { className: 'row' }, h('span', { className: 'dim' }, t('ownn') + own.map(c => c.name).join(', ')), h('button', { type: 'button', onclick: act(async () => { if (!confirm(`${t('alldir')}\n${st.dir || st.home}\n\n${names(own)}`)) return; await keep({ dir: st.dir, bring: true }); go(); }) }, t('pull')))),
        h('label', {}, t('max'), mx), h('label', {}, t('min'), mn), h('button', { className: 'go' }, t('save')))),
      h('div', { className: 'card' }, h('h2', {}, t('det')), h('label', {}, t('load'), ld), h('p', { className: 'dim' }, t('loadh')), h('label', {}, t('gpuuse'), gp), ['frames', 'names'].map(k => h('label', { className: 'ck' }, h('input', { type: 'checkbox', checked: s[k], onchange: act(e => keep({ [k]: e.target.checked })) }), t(k))), s.gpu && eng?.gpu && h('p', { className: 'warn' }, t('gpuno') + (eng.gpu === 'denied' ? t('gpudeny') : eng.gpu.slice(0, 160)) + '. ' + t('gpuretry')), eng?.model && h('p', { className: eng.model === 'tiny' ? 'warn' : 'dim' }, `${t(eng.model === 'tiny' ? 'mtiny' : 'mfull')} · ${eng.on || 'CPU'} · ${eng.ms} ms`)),
      h('div', { className: 'card' }, h('h2', {}, t('chpw')), h('form', { onsubmit: act(async e => { await api('password', 'POST', { old: o.value, password: n.value }); e.target.reset(); toast(t('saved')); }) }, h('label', {}, t('oldpw'), o), h('label', {}, t('newpw'), n), h('button', { className: 'go' }, t('save')))),
      h('div', { className: 'card' }, h('h2', {}, t('lang')), h('select', { 'aria-label': t('lang'), onchange: act(async e => { localStorage.lang = e.target.value; await speak(); go(); }) }, langs.map(l => h('option', { value: l.code, selected: l.code === lang, lang: l.code }, l.name))),
        h('p', { className: 'dim' }, t('langh')), h('div', { className: 'row' }, h('button', { onclick: () => h('a', { href: `/lang/${lang}.json`, download: `NextSurveillance-${lang}.json` }).click() }, t('langget')), h('button', { onclick: () => lf.click() }, t('langput')), lf,
          langs.some(l => l.code === lang && l.own) && h('button', { onclick: act(async () => { if (!confirm(t('langdelq'))) return; await api('lang/' + lang, 'DELETE'); await speak(); go(); }) }, t('langdel')))),
      h('div', { className: 'card' }, h('h2', {}, t('net')), !s.fixed && h('form', { onsubmit: act(async () => {
        const p = +po.value; if (p === s.port || !confirm(put('portq', p))) return; await api('port', 'PUT', { port: p });
        clear(); const direct = +(location.port || (location.protocol === 'https:' ? 443 : 80)) === s.port; main.append(h('div', { className: 'card' }, h('p', {}, put(direct ? 'portw' : 'portp', p))));
        if (direct) setTimeout(() => { location.href = `${location.protocol}//${location.hostname}:${p}/`; }, 6000);
      }) }, h('label', {}, t('port'), po), h('p', { className: 'dim' }, put('porth', `${s.port}–${s.port + 5}`)), h('button', { className: 'go' }, t('portgo'))), !s.icon && h('p', { className: 'warn' }, t('iconno')), h('p', { className: 'dim' }, put('domh', s.port))),
      h('div', { className: 'card about' }, h('img', { src: '/icon.png', alt: '', width: 64, height: 64 }), h('div', {}, h('b', {}, `NextSurveillance ${s.version}`), h('div', {}, `${t('author')}: ${AUTHOR}`), LINK && h('a', { href: LINK, target: '_blank', rel: 'noopener noreferrer' }, LINK.replace('https://', '')), h('div', { className: 'dim' }, t('terms')))));
  }
};
// ---------- storage: where recordings go and how much fits
const GB = 2 ** 30, FOREVER = 3650, put = (k, ...v) => v.reduce((s, x, i) => s.replaceAll('#@'[i], x), t(k)), under = (p, at) => p === at || p.startsWith(at + '/');
const size = b => b >= 1000 * GB ? (b / GB / 1024).toFixed(2) + ' TB' : (b / GB).toFixed(b < 10 * GB ? 1 : 0) + ' GB', limit = c => c.max_gb ? `${c.max_gb} GB` : c.days < FOREVER ? `${c.days} ${t('dayw')}` : t('nolim');
const holds = (st, p) => st.volumes.filter(v => under(p, v.at)).sort((a, b) => b.at.length - a.at.length)[0];
const volname = v => v.usb ? `${t('usbv')} (${v.at.slice(1)})` : v.at.replace('/volume', 'Volume '), freeof = v => put('freeof', size(v.free), size(v.total));
// Choose a volume, a shared folder on it and a folder inside. `none` is the text for "no choice of its own", which means `def`.
function placer(st, cur, none, def, told) {
  const at = cur && holds(st, cur), rest = at ? cur.slice(at.at.length + 1).split('/') : [], was = at && !at.usb ? rest.shift() : '';
  const vs = h('select', { onchange: () => turn(true) }, h('option', { value: '' }, `${none}: ${def}`), cur && !at && h('option', { value: cur, selected: true }, `${cur} (${t('lost')})`), st.volumes.map(v => h('option', { value: v.at, selected: v === at }, `${volname(v)} · ${freeof(v)}`)));
  const sh = h('select', { onchange: () => turn(false, true) }), sub = h('input', { value: rest.join('/'), maxLength: 200, autocomplete: 'off', spellcheck: false, oninput: () => told() }), ls = h('label', {}, t('share'), sh), lb = h('label', {}, t('subdir'), sub), no = h('div', { className: 'warn' }, t('grant'));
  const vol = () => st.volumes.find(v => v.at === vs.value);
  const turn = (fresh, moved) => {
    const v = vol();
    if (v && (fresh || !sh.options.length)) { const list = v.shares.map(s => s.name); if (!fresh && was && !list.includes(was)) list.unshift(was); sh.replaceChildren(...list.map(n => h('option', { value: n, selected: !fresh && n === was }, n + (v.shares.find(s => s.name === n)?.ok ? '' : ` (${t('noright')})`)))); }
    if (v && (fresh || moved)) sub.value = v.usb || sh.value !== 'NextSurveillance' ? 'NextSurveillance' : 'recordings';
    ls.hidden = !v || v.usb; lb.hidden = !v; no.hidden = !v || (v.usb ? v.ok : v.shares.find(s => s.name === sh.value)?.ok !== false); told();
  };
  const get = () => { const v = vol(), s = sub.value.trim().replace(/^\/+|\/+$/g, ''); return !v ? vs.value : [v.at, v.usb ? '' : sh.value, s].filter(Boolean).join('/'); };
  setTimeout(() => turn(), 0); return { el: h('div', { className: 'hrs' }, h('label', {}, t('where'), vs), ls, lb, no), get };
}
const KINDS = ['person', 'bike', 'car', 'pet']; let jump = null;
const num = (v, min) => h('input', { type: 'number', min, value: v, required: true }), pwd = a => h('input', { type: 'password', autocomplete: a, required: true });
const empty = () => main.append(h('div', { className: 'card' }, h('p', {}, t('none')), h('button', { className: 'go', onclick: () => { location.hash = 'cams'; } }, t('add'))));
function big(c) {
  const h265 = !nosub(c) && /265/.test(cname(c)), best = !h265, better = h265 && hevc(), l = new Live(best ? c.id : c.id + '_s', best ? cname(c) : '', best && !nosub(c) ? c.id + '_s' : ''), cap = h('span', { className: 'cap' }, c.name); lives.push(l);
  let first = better;
  l.told = () => { if (first) { first = false; l.upgrade(c.id, cname(c)); } cap.textContent = c.name + (l.id.endsWith('_s') ? ` · ${t('light')}` : ''); };
  const end = () => { l.stop(); lives = lives.filter(x => x !== l); box.remove(); removeEventListener('keydown', key); }, key = e => e.key === 'Escape' && end();
  const box = h('div', { className: 'big' }, h('div', { className: 'tools' }), h('div', { className: 'tile', id: 'big-' + c.id }, l.v, l.st, cap));
  const snd = h('button', { onclick: () => { l.v.muted = !l.v.muted; snd.classList.toggle('on', !l.v.muted); snd.setAttribute('aria-pressed', !l.v.muted); } }, t('snd')), back = h('button', { onclick: () => { if (document.fullscreenElement) document.exitFullscreen(); end(); } }, t('back'));
  box.firstChild.append(snd, whole(box), back); addEventListener('keydown', key); main.append(box); back.focus();
}
const st1 = p => p ? [p.codec, p.w && `${p.w}×${p.h}`, p.fps && `${p.fps} fps`].filter(Boolean).join(' · ') : t('nosub1');
const signed = (url, user, pass) => user ? url.replace('://', `://${encodeURIComponent(user)}:${pass}@`) : url;
// Find cameras, ask one for its streams, and open the form with everything filled in.
function seek() {
  clear(); const r = h('input', { placeholder: '192.168.1.0/24', autocomplete: 'off', spellcheck: false }), list = h('div'), b = h('button', { className: 'go' }, t('seekgo')); let last = { user: 'admin', pass: '' };
  const open = (f, box, btn) => {
    const u = h('input', { value: last.user, autocomplete: 'off', spellcheck: false }), p = h('input', { type: 'password', value: last.pass, autocomplete: 'new-password' }), out = h('div'), g = h('button', { className: 'go' }, t('getst'));
    btn.hidden = true;
    box.append(h('form', { style: 'margin-top:10px', onsubmit: async e => {
      e.preventDefault(); g.disabled = true; out.replaceChildren(h('p', { className: 'dim' }, t('conn')));
      try {
        const x = await api('streams', 'POST', { ip: f.ip, port: f.port, path: f.path, user: u.value, password: p.value }); last = { user: u.value, pass: p.value }; const pw = encodeURIComponent(p.value);
        out.replaceChildren(...x.cams.map((c, i) => h('div', { className: 'row', style: 'margin-top:8px' }, h('div', { style: 'flex:1' }, x.cams.length > 1 && h('b', {}, `${t('lens')} ${i + 1}`), h('div', {}, `${t('main1')}: ${st1(c.main)}`), h('div', { className: c.sub ? '' : 'warn' }, `${t('sub1')}: ${st1(c.sub)}`)),
          h('button', { type: 'button', onclick: () => form(null, { kbps: c.main.kbps, name: ((x.name || f.name || f.ip) + (x.cams.length > 1 ? ` ${i + 1}` : '')).slice(0, 60), url: signed(c.main.url, u.value, pw), sub_url: c.sub ? signed(c.sub.url, u.value, pw) : '' }) }, t('use')))));
      } catch (x) { out.replaceChildren(h('p', { className: 'err' }, x.message)); } finally { g.disabled = false; }
    } }, h('label', {}, t('camuser'), u), h('label', {}, t('campw'), p), g, out)); p.focus();
  };
  const run = async e => {
    e?.preventDefault(); b.disabled = true; list.replaceChildren(h('p', { className: 'dim' }, t('seeking')));
    try {
      const x = await api('seek', 'POST', { range: r.value });
      list.replaceChildren(...x.found.length ? x.found.map(f => { const box = h('div', { className: 'card' }), btn = h('button', { onclick: () => f.onvif ? open(f, box, btn) : form(null, { name: f.ip, url: `rtsp://admin:@${f.ip}:554/`, sub_url: '' }) }, f.onvif ? t('getst') : t('typeit'));
        box.append(h('div', { className: 'row' }, h('b', {}, f.name || f.ip), h('span', { className: 'dim' }, [f.name && f.ip, f.have && t('have')].filter(Boolean).join(' · ')), h('span', { style: 'flex:1' }), btn)); if (!f.onvif) box.append(h('div', { className: 'dim' }, t('noonvif'))); return box; }) : [h('p', { className: 'warn' }, t('seek0'))]);
    } catch (x) { list.replaceChildren(h('p', { className: 'err' }, x.message)); } finally { b.disabled = false; }
  };
  main.append(h('div', { className: 'card' }, h('h2', {}, t('seek')), h('p', { className: 'dim' }, t('seekh')), h('form', { onsubmit: run }, h('label', {}, t('seekr'), r), h('div', { className: 'row' }, b, h('button', { type: 'button', onclick: () => go() }, t('back'))))), list); run();
}
function form(c, pre) {
  clear(); const n = h('input', { value: c?.name || pre?.name || '', required: true, maxLength: 60 }), u = h('input', { value: c?.url || pre?.url || '', required: true, placeholder: 'rtsp://admin:password@192.168.1.10:554/stream1', autocomplete: 'off', spellcheck: false }), s = h('input', { value: c?.sub_url || pre?.sub_url || '', autocomplete: 'off', spellcheck: false });
  const chs = h('div'), as = c && h('button', { type: 'button', onclick: async () => {
    as.disabled = true; chs.replaceChildren(h('p', { className: 'dim' }, t('conn')));
    try {
      const x = await api(`cameras/${c.id}/streams`, 'POST'), say = h('p'), put = k => { s.value = k.sub ? signed(k.sub.url, x.user, '***') : c.sub_url || ''; say.className = k.sub ? '' : 'warn'; say.textContent = k.sub ? `${t('autosub1')} (${st1(k.sub)})` : t('autosub0'); };
      chs.replaceChildren(say); if (x.cams.length === 1) put(x.cams[0]); else chs.prepend(h('p', { className: 'dim' }, t('morech')), h('div', { className: 'row' }, x.cams.map((k, i) => h('button', { type: 'button', onclick: () => put(k) }, `${t('lens')} ${i + 1}`))));
    } catch (x) { chs.replaceChildren(h('p', { className: 'err' }, x.message)); } finally { as.disabled = false; }
  } }, t('autosub'));
  const e = h('input', { type: 'checkbox', checked: c?.enabled ?? true }), hm = m => pad(m / 60 | 0) + ':' + pad(m % 60), mins = v => { const [a, b] = v.split(':').map(Number); return a * 60 + b; };
  const isEv = !!c && c.record && (c.mode === 'motion' || c.mode === 'object'), now = !c ? 'always' : !c.record ? 'none' : isEv ? 'event' : c.mode, md = h('select', { onchange: () => turn() }, ['always', 'event', 'hours', 'none'].map(x => h('option', { value: x, selected: x === now }, t('m_' + x))));
  const hs = c && c.mode === 'hours' ? c.hours : [480, 1080], hf = h('input', { type: 'time', required: true, value: hm(hs[0]) }), ht = h('input', { type: 'time', required: true, value: hm(hs[1]) }), wds = t('wd').split(',').map((_, i) => h('input', { type: 'checkbox', checked: c?.wdays?.[i] ?? true }));
  const hrs = h('div', { className: 'hrs' }, h('div', { className: 'row' }, h('label', {}, t('hfrom'), hf), h('label', {}, t('hto'), ht)), h('div', { className: 'row' }, t('wd').split(',').map((x, i) => h('label', { className: 'ck' }, wds[i], x)))), hint = h('div', { className: 'dim' });
  let guess = () => {}; const turn = () => { guess(); const m = md.value; hrs.hidden = m !== 'hours'; what.hidden = m !== 'event'; hint.hidden = m === 'always' || m === 'none'; hint.textContent = hint.hidden ? '' : t('h_' + (m === 'event' ? any.checked ? 'motion' : 'object' : m)); off.hidden = off.disabled = m === 'event'; if (m === 'event' && sens.value === '0') sens.value = '2'; };
  const any = h('input', { type: 'checkbox', checked: isEv && c.mode === 'motion', onchange: () => turn() }), had = c?.detect && c.kinds.length ? c.kinds : null, ks = KINDS.map(k => h('input', { type: 'checkbox', checked: (isEv ? had || [] : had || KINDS).includes(k) }));
  const what = h('fieldset', {}, h('legend', {}, t('what_rec')), h('div', { className: 'row' }, h('label', { className: 'ck' }, any, t('anymove')), KINDS.map((k, i) => h('label', { className: 'ck' }, ks[i], t(k))))), off = h('option', { value: 0, selected: !!c && !c.detect && !isEv }, t('s0'));
  const sens = h('select', {}, [1, 2, 3].map(x => h('option', { value: x, selected: x === (c?.sens || 2) && !(c && !c.detect && !isEv) }, t('s' + x))), off);
  // where to record, how much, and what that comes to
  let st = null, mine = null, pl = null; const kind0 = c?.max_gb ? 'gb' : c && c.days < FOREVER ? 'days' : 'none', lk = h('select', { onchange: () => guess() }, ['none', 'gb', 'days'].map(x => h('option', { value: x, selected: x === kind0 }, t('lim_' + x))));
  const lg = num(c?.max_gb || 100, 1), ld = num(kind0 === 'days' ? c.days : 30, 1), est = h('div', { className: 'dim' }), big1 = h('div', { className: 'warn' }), bc = h('input', { type: 'checkbox', checked: true }), br = h('div', { hidden: true }, h('label', { className: 'ck' }, bc, t('bring')), h('div', { className: 'dim' }, t('bring0')));
  const slot = h('div', {}, h('p', { className: 'dim' }, t('conn'))), lims = h('fieldset', {}, h('legend', {}, t('disk')), slot, br, h('label', {}, t('lim'), lk), lg, ld, est, big1); lg.max = 1e6; ld.max = FOREVER - 1; lg.setAttribute('aria-label', t('lim_gb')); ld.setAttribute('aria-label', t('lim_days')); for (const x of [lg, ld]) x.addEventListener('input', () => guess()); hf.addEventListener('input', () => guess()); ht.addEventListener('input', () => guess()); wds.forEach(x => x.addEventListener('change', () => guess()));
  const room = () => { const v = holds(st, pl.get() || st.dir || st.home); return v && { v, all: Math.max(0, v.total - v.keep), now: Math.max(0, v.free - v.keep + (mine?.on[v.at] || 0)) }; };
  guess = () => {
    const k = lk.value; lg.hidden = lg.disabled = k !== 'gb'; ld.hidden = ld.disabled = k !== 'days'; est.textContent = big1.textContent = ''; if (!st) return;
    br.hidden = !c || !mine?.used || pl.get() === (c.dir || '');
    const q = st.max_gb, m = md.value; if (q) lg.max = q; if (m === 'none') return;
    let per = mine?.bps ? mine.bps : pre?.kbps ? pre.kbps * 125 : 5e5, upto = false; const from = mine?.bps ? 'src_real' : pre?.kbps ? 'src_cam' : 'src_guess';
    if (m === 'hours') { const span = (mins(ht.value || '0:0') - mins(hf.value || '0:0') + 1440) % 1440 || 1440; per *= span * 60 * wds.filter(x => x.checked).length / 7; } else per *= 86400;
    if (m === 'event') { if (isEv && mine?.day) per = mine.day; else upto = true; }
    const rm = room(), say = [], info = `(${put('perday', size(per))}, ${t(from)})`; let need = 0, n = 0;
    if (k === 'gb') { need = lg.value * GB; n = need / per; say.push(per > 0 && need ? `${put(upto ? 'atleast' : 'estd', n < 2 ? `${Math.round(n * 24)} ${t('hourw')}` : `${n < 10 ? n.toFixed(1) : Math.round(n)} ${t('dayw')}`)} ${info}.` : ''); if (q) say.push(put('quotais', q)); }
    else if (k === 'days') { need = ld.value * per; say.push(`${put(upto ? 'atmost' : 'estg', size(need))} ${info}.`); }
    else { say.push(info.slice(1, -1).replace(/^./, x => x.toUpperCase()) + '.'); if (rm) say.push(put('full0', size(rm.v.keep))); if (q) say.push(put('fullq', q + ' GB')); }
    est.textContent = say.filter(Boolean).join(' ');
    if (upto && k === 'days') return; // only an upper bound: no reason for an alarm
    big1.textContent = !need ? '' : rm && need > rm.all ? put('toobig', size(rm.all)) : k === 'days' && q && need > q * GB ? put('overq', q + ' GB') : rm && need > rm.now ? put('toofree', size(rm.now)) : '';
    big1.className = rm && need > rm.all ? 'err' : 'warn';
  };
  api('storage').then(x => { st = x; mine = c && x.cams.find(y => y.id === c.id); pl = placer(x, c?.dir || '', t('bygen'), x.dir || x.home, () => guess()); slot.replaceChildren(pl.el, ...(mine?.away ? [h('div', { className: 'err' }, t('away') + mine.at)] : [])); }).catch(x => slot.replaceChildren(h('p', { className: 'err' }, x.message)));
  let zone = c?.zone || [], view = null; const NS = 'http://www.w3.org/2000/svg', svg = document.createElementNS(NS, 'svg'), poly = document.createElementNS(NS, 'polygon'); svg.setAttribute('viewBox', '0 0 1 1'); svg.setAttribute('preserveAspectRatio', 'none'); svg.append(poly);
  const dz = () => { poly.setAttribute('points', zone.map(p => p.join()).join(' ')); svg.querySelectorAll('ellipse').forEach(x => x.remove()); for (const [x, y] of zone) { const o = document.createElementNS(NS, 'ellipse'); for (const [k, v] of Object.entries({ cx: x, cy: y, rx: .007, ry: .0125 })) o.setAttribute(k, v); svg.append(o); } }; dz();
  svg.addEventListener('click', ev => { const r = svg.getBoundingClientRect(); if (zone.length < 40) zone = [...zone, [(ev.clientX - r.left) / r.width, (ev.clientY - r.top) / r.height].map(v => +Math.min(1, Math.max(0, v)).toFixed(4))]; dz(); });
  const zb = h('div', { className: 'zone', hidden: true }), zd = h('button', { type: 'button', onclick: () => { if (view) return; view = new Live(nosub(c) ? c.id : c.id + '_s', cname(c)); lives.push(view); zb.append(h('div', { className: 'tile' }, view.v, view.st, svg)); zb.hidden = false; } }, t('zdraw') + (zone.length ? ' ✓' : ''));
  const box = h('fieldset', {}, h('legend', {}, t('det')), h('label', {}, t('sens'), sens),
    c && h('div', {}, h('div', { className: 'dim' }, t('zonehelp')), h('div', { className: 'row' }, zd, h('button', { type: 'button', onclick: () => { zone = []; dz(); } }, t('zclear'))), zb));
  turn();
  main.append(h('div', { className: 'card' }, h('h2', {}, c ? t('edit') : t('add')), h('form', { onsubmit: act(async () => {
    // without a choice of what to record for, everything is recognised (or what was chosen before)
    const ev = md.value === 'event', kinds = ev ? KINDS.filter((_, i) => ks[i].checked) : !isEv && had || KINDS, mode = ev ? any.checked ? 'motion' : 'object' : md.value === 'none' ? 'always' : md.value;
    const max_gb = lk.value === 'gb' ? +lg.value : 0, days = lk.value === 'days' ? +ld.value : FOREVER;
    if (mine && max_gb && mine.used > max_gb * GB && !confirm(put('shrink', size(mine.used - max_gb * GB)))) return;
    if (mine && mine.used && days < FOREVER && days < c.days && mine.first < Date.now() / 1000 - days * 86400 && !confirm(put('shrinkd', days))) return;
    await api(c ? 'cameras/' + c.id : 'cameras', c ? 'PUT' : 'POST', { ...pl && { dir: pl.get(), bring: bc.checked }, max_gb, days, name: n.value, url: u.value, sub_url: s.value, enabled: e.checked, record: md.value !== 'none', mode, hours: [mins(hf.value), mins(ht.value)], wdays: wds.map(x => x.checked), detect: ev ? kinds.length > 0 : sens.value !== '0', kinds, sens: +sens.value || c?.sens || 2, zone: zone.length > 2 ? zone : [] }); toast(t('saved')); go(); }) },
    h('label', {}, t('name'), n), h('label', {}, t('url'), u), h('div', { className: 'dim' }, t('urlhint')), h('label', {}, t('sub'), s), as && h('div', {}, as, chs), h('label', { className: 'ck' }, e, t('en')), h('label', {}, t('mode'), md), what, hint, hrs, lims, box,
    h('div', { className: 'row' }, h('button', { className: 'go' }, t('save')), h('button', { type: 'button', onclick: () => go() }, t('back')))))); n.focus();
}
function account(setup) {
  clear(); nav.hidden = true; const p = pwd(setup ? 'new-password' : 'current-password');
  main.append(h('div', { className: 'card login' }, h('h2', {}, setup ? t('mk') : 'NextSurveillance'), h('form', { onsubmit: act(async () => { await api(setup ? 'setup' : 'login', 'POST', { password: p.value }); if (setup) location.hash = 'cams'; go(); }) }, h('label', {}, t('pw'), p), setup && h('p', { className: 'dim' }, t('mk2')), h('button', { className: 'go' }, setup ? t('save') : t('in'))))); p.focus();
}
// ---------- signals: what the detector sees at this moment
let sound = localStorage.sound !== '0', ac = null, names = {}; const told = {}, TITLE = document.title;
const wake = () => { try { ac ??= new AudioContext(); ac.resume(); } catch {} }; // browsers allow sound only after a click
addEventListener('pointerdown', wake);
function beep() {
  if (!sound || !ac || ac.state !== 'running') return;
  [880, 1175].forEach((f, i) => { const o = ac.createOscillator(), g = ac.createGain(), at = ac.currentTime + i * .16; o.frequency.value = f; g.gain.setValueAtTime(.15, at); g.gain.exponentialRampToValueAtTime(.001, at + .15); o.connect(g).connect(ac.destination); o.start(at); o.stop(at + .16); });
}
// What the detector saw, by camera: [time of the picture, boxes by number], and movement nobody explained. The picture on the
// screen is held back a little, so mostly both the look before it and the one after it are known, and the boxes glide in between.
const sights = {}, LOOK = .27, ahead = []; // LOOK: the detector's own decoder is this much later than the stream
function note(r) {
  ahead.push(r.got / 1000 - r.at); if (ahead.length > 80) ahead.shift(); // the browser's clock against the NAS: the quickest answer tells it best
  for (const id of new Set([...Object.keys(sights), ...Object.keys(r.cams)])) {
    const c = r.cams[id], s = sights[id] ??= { looks: [], moves: [] }, l = s.looks.at(-1), at = c ? c.at : r.at;
    if (at && (c || l?.[1].size) && !(l?.[0] >= at)) s.looks.push([at, new Map((c?.boxes || []).map(b => [b[0], b]))]);
    else if (c && l && l[0] === at) l[1] = new Map(c.boxes.map(b => [b[0], b]));
    s.moves.push([r.at, c?.moves || []]); if (s.moves.length > 200) s.moves.shift(); if (s.looks.length > 200) s.looks.shift();
  }
}
function boxes(el) {
  const l = lives.find(l => l.v.parentNode === el), v = l?.v; if (!v) return;
  let o = el.querySelector('.boxes'); if (!o) el.append(o = h('div', { className: 'boxes' }));
  const s = sights[el.id.replace(/^\w+-/, '')], all = [];
  if (s && l.st.hidden && !l.late && v.videoWidth) {
    const shown = l.hl?.playingDate?.getTime() / 1000 || Date.now() / 1000 - Math.min(...ahead) - l.delay, at = shown + LOOK, n = s.looks.findLastIndex(x => x[0] <= at), a = s.looks[n], b = s.looks[n + 1];
    const add = (x, r) => all.push([x[0], t(x[1] + '1'), x[2] ? 'go' : '', ...r]);
    if (a) for (const [id, x] of a[1]) {
      const y = b?.[1].get(id), from = b && Math.max(a[0], b[0] - 1), k = y ? Math.max(0, (at - from) / (b[0] - from)) : Math.min(at - a[0], 1); // after a long pause it moved only lately
      add(x, x.slice(3, 7).map((p, i) => y ? p + (y[3 + i] - p) * k : p + (x[7 + i % 2] || 0) * k));
    }
    if (b && b[0] - at < .2) for (const [id, y] of b[1]) if (!a?.[1].has(id)) add(y, y.slice(3, 7));
    (s.moves.findLast(x => x[0] <= at)?.[1] || []).forEach((r, i) => all.push(['m' + i, '', 'mv', ...r]));
  }
  place(el, o, v, all);
}
setInterval(() => { if (!document.hidden) document.querySelectorAll('[id^=live-],[id^=big-]').forEach(boxes); }, 80);
function place(el, o, v, all) {
  const W = el.clientWidth, H = el.clientHeight, k = Math.min(W / v.videoWidth, H / v.videoHeight) || 0, w = v.videoWidth * k, q = v.videoHeight * k; // the picture inside its black bars
  o.style.cssText = `left:${(W - w) / 2}px;top:${(H - q) / 2}px;width:${w}px;height:${q}px`;
  const old = new Map([...o.children].map(x => [x.dataset.id, x])), small = w < 640, high = small ? 14 : 18, taken = []; o.classList.toggle('small', small);
  // a name that would cover another is left out; things that move come first. At the upper edge the name goes inside the box.
  const mute = new Set(all.filter(a => a[1]).sort((a, b) => (b[2] === 'go') - (a[2] === 'go')).filter(([, name, , x1, y1]) => {
    const b = Math.max(high, y1 / 1000 * q), l = x1 / 1000 * w, r = [l, b - high, l + name.length * (/[^\x00-\u024f\u1e00-\u1eff]/.test(name) ? high - 3 : small ? 6 : 7) + 8, b];
    if (taken.some(p => p[0] < r[2] && r[0] < p[2] && p[1] < r[3] && r[1] < p[3])) return true; taken.push(r);
  }).map(a => '' + a[0]));
  for (const [id, name, look, x1, y1, x2, y2] of all) {
    let x = old.get('' + id); old.delete('' + id); if (!x) { o.append(x = h('i', {}, name && h('span'))); x.dataset.id = id; }
    if (name && x.firstChild && x.firstChild.textContent !== name) x.firstChild.textContent = name;
    x.className = look + (mute.has('' + id) ? ' mute' : '') + (y1 / 1000 * q < high ? ' in' : ''); x.style.cssText = `left:${x1 / 10}%;top:${y1 / 10}%;width:${(x2 - x1) / 10}%;height:${(y2 - y1) / 10}%`;
  }
  old.forEach(x => x.remove());
}
let seq = null;
async function signals() {
  if (nav.hidden) return false;
  const r = await api('now' + (seq === null ? '' : '?after=' + seq)).catch(() => null); if (!r) { seq = null; return false; }
  const now = r.cams; seq = r.seq; r.got = Date.now(); if (r.at) note(r); document.body.classList.toggle('noframe', !r.frames); document.body.classList.toggle('noname', !r.names);
  for (const el of document.querySelectorAll('[id^=live-],[id^=big-]')) {
    const s = now[el.id.replace(/^\w+-/, '')], text = s?.kinds.length ? s.kinds.map(k => t(k + '1')).join(', ') : s?.motion ? t('moving') : '';
    el.classList.toggle('ob', !!s?.kinds.length); el.classList.toggle('mo', !!s?.motion && !s.kinds.length);
    let b = el.querySelector('.sig'); if (!b) el.append(b = h('span', { className: 'sig' })); if (b.textContent !== text) b.textContent = text; b.hidden = !text;
  }
  const seen = Object.entries(now).filter(([, s]) => s.kinds.length), news = [];
  for (const [id, s] of seen) for (const k of s.kinds) { if (Date.now() - (told[id + k] || 0) > 15000) news.push([id, k]); told[id + k] = Date.now(); } // the same thing is told once
  if (seen.some(([id]) => !names[id])) names = Object.fromEntries((await api('cameras').catch(() => ({ cameras: [] }))).cameras.map(c => [c.id, c.name]));
  const say = (id, ks) => `${ks.map(k => t(k + '1')).join(', ')} · ${names[id] || '?'}`;
  document.title = seen.length ? '● ' + say(seen[0][0], seen[0][1].kinds) : TITLE;
  if (news.length) { beep(); toast(news.map(([id, k]) => say(id, [k])).join('  |  ')); }
}
// each question waits at the NAS for something new; other pages need no hurry
(async () => { for (;;) { const ok = await signals().catch(() => false); await new Promise(go => setTimeout(go, ok !== false && !document.hidden && document.querySelector('[id^=live-],[id^=big-]') ? 40 : 1000)); } })();
const AUTHOR = 'Tien Nguyen', LINK = 'https://github.com/tiennguyenanh/NextSurveillance';
let turn = 0;
async function go() {
  const my = ++turn, k = pages[location.hash.slice(1)] ? location.hash.slice(1) : 'live'; clear(); document.documentElement.lang = lang;
  nav.hidden = false; nav.replaceChildren(h('b', {}, 'NextSurveillance'), ...Object.keys(pages).map(p => h('a', { href: '#' + p, className: p === k ? 'on' : '' }, t(p))), h('span', { className: 'sp' }), h('button', { onclick: e => { sound = !sound; localStorage.sound = +sound; e.target.textContent = t('snd' + +sound); wake(); beep(); } }, t('snd' + +sound)), h('button', { onclick: act(async () => { await api('logout', 'POST'); account(false); }) }, t('out')));
  try { await pages[k](); } catch (x) { if (my === turn && !nav.hidden) main.append(h('p', { className: 'err' }, x.message)); }
}
addEventListener('hashchange', go);
speak().then(() => api('me')).then(m => { m.setup ? account(true) : m.login ? go() : account(false); }).catch(x => { main.append(h('p', { className: 'err' }, x.message)); });

// SeeAgents service worker (phone app on a secure origin, i.e. through the relay).
// A push carries the desktop's envelope sealed with this phone's device key: the relay and
// the push service only ever see ciphertext. It is opened here with the key the app keeps
// in IndexedDB; anything that cannot be opened falls back to a generic notice.
importScripts('/vendor/nacl-fast.min.js');

self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));

const TEXT = {
  en: { allow: 'Allow', deny: 'Deny', needs: 'needs you', approval: 'asks for permission', failed: 'failed', done: 'finished', generic: 'An agent needs you or finished.', more: '+{n} more' },
  ko: { allow: '허용', deny: '거부', needs: '응답 필요', approval: '허락을 기다림', failed: '실패', done: '완료', generic: '에이전트가 기다리거나 일을 마쳤습니다.', more: '외 {n}건' },
  ja: { allow: '許可', deny: '拒否', needs: '応答待ち', approval: '許可待ち', failed: '失敗', done: '完了', generic: 'エージェントが待っているか、作業を終えました。', more: 'ほか{n}件' },
  zh: { allow: '允许', deny: '拒绝', needs: '需要你', approval: '等待许可', failed: '失败', done: '完成', generic: '有智能体在等你，或已完成工作。', more: '另有 {n} 条' },
};
function language(locale) {
  const l = (locale || 'en').toLowerCase();
  return l.startsWith('ko') ? 'ko' : l.startsWith('ja') ? 'ja' : l.startsWith('zh') ? 'zh' : 'en';
}

function unb64(s) {
  const b = atob(s.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((s.length + 3) % 4));
  return Uint8Array.from(b, (c) => c.charCodeAt(0));
}

function readPreference(key) {
  return new Promise((resolve) => {
    const req = indexedDB.open('seeagents', 1);
    req.onupgradeneeded = () => req.result.createObjectStore('kv');
    req.onerror = () => resolve(null);
    req.onsuccess = () => {
      const db = req.result;
      const get = db.transaction('kv').objectStore('kv').get(key);
      get.onsuccess = () => { db.close(); resolve(get.result); };
      get.onerror = () => { db.close(); resolve(null); };
    };
  });
}

function b64(bytes) {
  return btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

async function contents(env) {
  if (!env || !env.n || !env.c) return null;
  const hosts = await readPreference('phone_hosts').catch(() => null);
  // Older paired phones may receive a push before opening the upgraded app.
  // The former key identifies no host/device, so it can only display a notice.
  const legacy = hosts == null ? await readPreference('device_key').catch(() => null) : null;
  const candidates = Array.isArray(hosts) ? hosts : typeof legacy === 'string' ? [{ via: self.location.origin, key: legacy }] : [];
  for (const host of candidates) {
    try {
      if (host.via !== self.location.origin) continue;
      const plain = self.nacl.secretbox.open(unb64(env.c), unb64(env.n), unb64(host.key));
      if (!plain) continue;
      const msg = JSON.parse(new TextDecoder().decode(plain));
      if (msg.type !== 'push' || typeof msg.ts !== 'number' || Math.abs(Date.now() - msg.ts) > 15 * 60 * 1000) return null;
      if (Array.isArray(msg.notices) && msg.notices.length) return { host: host.desktop && host.device ? host : null, msg };
    } catch { /* malformed or not for this host */ }
  }
  return null;
}

function actionOf(item) {
  const a = item.msg.notices[0]?.approval;
  return item.host && item.msg.notices.length === 1 && item.msg.notices[0].kind === 'approval'
    && Math.abs(Date.now() - item.msg.ts) < 5 * 60 * 1000
    && typeof a?.id === 'string' && typeof a?.ticket === 'string' ? a : null;
}

async function answer(env, decision) {
  try {
    const item = await contents(env);
    const a = item && actionOf(item);
    if (!a || !['allow', 'deny'].includes(decision)) return false;
    const { host } = item;
    const key = unb64(host.key);
    const tag = new TextEncoder().encode('seeagents-relay-auth');
    const tokenInput = new Uint8Array(tag.length + key.length);
    tokenInput.set(tag);
    tokenInput.set(key, tag.length);
    const token = b64(new Uint8Array(await crypto.subtle.digest('SHA-256', tokenInput)));
    const rid = b64(crypto.getRandomValues(new Uint8Array(12)));
    const n = crypto.getRandomValues(new Uint8Array(24));
    const req = { ts: Date.now(), rid, method: 'POST', path: '/api/phone/approve',
      body: { id: a.id, ticket: a.ticket, decision } };
    const c = self.nacl.secretbox(new TextEncoder().encode(JSON.stringify(req)), n, key);
    const res = await fetch(`/v1/rpc/${encodeURIComponent(host.desktop)}`, {
      method: 'POST', headers: { 'Content-Type': 'application/json', 'X-SeeAgents': '1', 'X-SeeAgents-Device-Token': token },
      body: JSON.stringify({ device: host.device, env: { n: b64(n), c: b64(c) } }),
      signal: AbortSignal.timeout(10000),
    });
    if (!res.ok) return false;
    const reply = (await res.json()).env;
    const plain = self.nacl.secretbox.open(unb64(reply.c), unb64(reply.n), key);
    if (!plain) return false;
    const result = JSON.parse(new TextDecoder().decode(plain));
    return result.rid === rid && result.status === 200 && result.body?.ok === true;
  } catch {
    return false;
  }
}

self.addEventListener('push', (event) => {
  event.waitUntil(
    Promise.resolve().then(() => event.data && event.data.json()).catch(() => null).then(async (env) => {
      const item = await contents(env);
      const preferred = await readPreference('phone_language').catch(() => null);
      const t = TEXT[language(typeof preferred === 'string' ? preferred : self.navigator.language)];
      const base = { icon: '/icons/icon-192.png', badge: '/icons/icon-192.png', renotify: true };
      if (!item) {
        return self.registration.showNotification('SeeAgents', { ...base, body: t.generic, tag: 'seeagents' });
      }
      const { host, msg: { notices } } = item;
      const first = notices[0];
      const title = [host?.desktopName || host?.desktop.slice(-8), first.project, t[first.kind] || ''].filter(Boolean).join(' · ') || 'SeeAgents';
      let body = first.title || '';
      if (notices.length > 1) body += `\n${t.more.replace('{n}', notices.length - 1)}`;
      return self.registration.showNotification(title, {
        ...base,
        body,
        tag: `seeagents:${host?.desktop || ''}:${first.key || ''}`,
        data: { open: first.key || null, host: host?.desktop, env },
        ...(actionOf(item) ? { actions: [{ action: 'allow', title: t.allow }, { action: 'deny', title: t.deny }] } : {}),
      });
    }),
  );
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const data = event.notification.data || {};
  const key = data.open;
  const target = `/${data.host ? '?phoneHost=' + encodeURIComponent(data.host) : ''}${key ? '#/?open=' + encodeURIComponent(key) : ''}`;
  event.waitUntil((async () => {
    if (event.action && await answer(data.env, event.action)) return;
    // On failure (including expiry) open the app for a fresh decision.
    const list = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    const open = list.find((c) => 'focus' in c);
    if (open) {
      try {
        const client = await open.navigate(target);
        if (client) return client.focus();
      } catch { /* open a new window instead */ }
    }
    return self.clients.openWindow(target);
  })());
});

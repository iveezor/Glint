import { createCipheriv, createDecipheriv, randomBytes } from 'node:crypto';
import { readFileSync, writeFileSync, existsSync, renameSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';
import { card, digest, fetchReleases } from './feed.mjs';

// The artifact is public. Authenticate and encrypt delivery receipts before upload.
const key = Buffer.from(process.env.DCODE_STATE_KEY || '', 'hex');
if (key.length !== 32) throw Error('Missing delivery key');
const file = 'receipts.bin';
function load() {
  const buf = readFileSync('previous.bin');
  const dec = createDecipheriv('aes-256-gcm', key, buf.subarray(0, 12));
  dec.setAuthTag(buf.subarray(12, 28));
  return JSON.parse(Buffer.concat([dec.update(buf.subarray(28)), dec.final()]).toString());
}
function save(state) {
  const iv = randomBytes(12);
  const enc = createCipheriv('aes-256-gcm', key, iv);
  const body = Buffer.concat([enc.update(JSON.stringify(state)), enc.final()]);
  writeFileSync(file + '.tmp', Buffer.concat([iv, enc.getAuthTag(), body]));
  renameSync(file + '.tmp', file);
}
function hook(value) {
  const match = /^(\d{17,20})\/(\d{17,20})\/([A-Za-z0-9._-]{30,})$/.exec(value || '');
  if (!match) throw Error('Missing Discord webhook configuration');
  const [, channel, id, token] = match;
  const base = 'https://discord.com/api/v10/webhooks/' + id + '/' + token;
  return async (method, path, body) => {
    for (let i = 0; i < 4; i++) {
      let res, json;
      try {
        res = await fetch(base + path, { method, body, redirect: 'error',
          headers: { 'User-Agent': 'DiscordBot (https://github.com/iveezor/Glint, 1.0)' },
          signal: AbortSignal.timeout(30000) });
        json = await res.json();
      } catch {
        // Don't print HTTP errors containing webhook URLs.
        throw Error('Discord request or response failed (' + method + ', ' + (res?.status || 'network') + ')');
      }
      if (res.status === 429) {
        await sleep(Math.min(60000, (Number(json.retry_after) || 2) * 1000 + 250));
        continue;
      }
      if (!res.ok) throw Error('Discord HTTP ' + res.status + ', code ' + Number(json.code));
      if (json.channel_id !== channel || (method === 'GET' ? json.id : json.webhook_id) !== id)
        throw Error('Wrong webhook or destination channel');
      return json;
    }
    throw Error('Discord rate limit persisted');
  };
}

const hooks = {
  releases: hook(process.env.DCODE_RELEASES),
  changelog: hook(process.env.DCODE_CHANGELOG)
};
const rows = await fetchReleases();
if (!rows.length) console.log('No public releases.');
const seeded = existsSync('previous.bin');
const state = seeded ? load() : { posts: {}, saved: 0 };
const launchId = 484547314; // 0.11.1 was posted by D:CODE before enabling this workflow.
const jobs = [];
for (const r of rows) {
  if (r.id === launchId) continue;
  // After prolonged inactivity or expired artifacts, never replay older history.
  if (!seeded && Date.now() - Date.parse(r.published_at) > 48 * 3600000) continue;
  for (const name of Object.keys(hooks)) {
    const index = r.id + ':' + name;
    const old = state.posts[index];
    const data = card(r, name);
    const hash = digest(data);
    if (old?.hash !== hash) jobs.push({ name, index, data, hash, old });
  }
}
console.log(rows.length + ' builds checked, ' + jobs.length + ' pending updates.');
if (jobs.length || process.env.GITHUB_EVENT_NAME === 'workflow_dispatch' || !seeded) {
  for (const [name, api] of Object.entries(hooks)) {
    await api('GET', '');
    console.log('Verified ' + name + ' destination.');
  }
}
for (const { name, index, data, hash, old } of jobs) {
  const filename = name + '.jpg';
  if (old && !/^\d{17,20}$/.test(old.id)) throw Error('Invalid delivery record');
  const form = new FormData();
  data.attachments = [{ id: 0, filename }];
  if (!old) data.flags = 32768 | 4096;
  form.append('payload_json', JSON.stringify(data));
  const art = readFileSync(new URL(filename, import.meta.url));
  form.append('files[0]', new Blob([art], { type: 'image/jpeg' }), filename);
  const msg = await hooks[name](old ? 'PATCH' : 'POST',
    (old ? '/messages/' + old.id : '') + '?wait=true&with_components=true', form);
  if (!/^\d{17,20}$/.test(msg.id)) throw Error('No Discord receipt');
  state.posts[index] = { id: msg.id, hash };
  state.saved = Date.now();
  save(state);
  console.log((old ? 'Updated ' : 'Published ') + index);
}
if (!seeded || jobs.length || Date.now() - state.saved > 86400000) {
  state.saved = Date.now();
  save(state);
}

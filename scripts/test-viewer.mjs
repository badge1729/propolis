// Exercise the embedded JavaScript and the real Unix monitor without a graphical session.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';

const exe = resolve(process.argv[2]);
const dir = mkdtempSync(join(tmpdir(), 'propolis-viewer-'));
const options = {
  cwd: dir, encoding: 'utf8', timeout: 30000,
  env: { ...process.env, PATH: dir + ':' + process.env.PATH, PROPOLIS_NO_UI: '1',
    PROPOLIS_WORKSPACE_SESSION_DIR: join(dir, '.registry') }
};
const run = (...args) => JSON.parse(execFileSync(exe, ['--project', dir, ...args], options));
const failure = Promise.withResolvers();
let viewer;
async function verify() {
  writeFileSync(join(dir, process.platform === 'darwin' ? 'open' : 'xdg-open'), '#!/bin/sh\nexit 0\n', { mode: 0o700 });
  const { root } = run('open', 'Viewer smoke test');
  const content = 'A saved observation.';
  const { id, revision } = run('request', JSON.stringify({ op: 'write', root, content }));
  run('stop');
  viewer = spawn(exe, ['ui', '--project', dir, '--root', root], { cwd: dir, env: options.env });
  viewer.once('error', failure.reject);
  viewer.once('exit', code => failure.reject(new Error('Viewer exited during checks with code ' + code)));
  const lines = createInterface({ input: viewer.stderr });
  const [line] = await once(lines, 'line');
  const url = new URL(line.match(/http:\/\/127\.0\.0\.1:\d+\/\S+/)?.[0]);
  const page = await fetch(url);
  assert.match(await page.text(), /src="app\.js"/);
  const module = await fetch(new URL('browser.js', url));
  assert.equal(module.status, 200);
  const { browserHost } = await import('data:text/javascript;base64,' + Buffer.from(await module.arrayBuffer()).toString('base64'));
  const http = fetch;
  const detail = Promise.withResolvers();
  const live = Promise.withResolvers();
  const saved = Promise.withResolvers();
  const retired = Promise.withResolvers();
  globalThis.location = url;
  globalThis.history = { replaceState(state) { this.state = state; url.hash = ''; } };
  globalThis.document = {
    getElementById: () => ({}), createElement: () => ({ setAttribute() {} }), addEventListener() {},
    body: { append: banner => {
      if (banner.textContent.includes('another tab')) retired.resolve();
      else failure.reject(new Error(banner.textContent));
    } }
  };
  globalThis.fetch = (path, options) => http(new URL(path, url), {
    ...options, headers: { ...options.headers, Origin: url.origin }
  });
  const host = await browserHost();
  assert.equal(url.hash, '');
  const generation = crypto.randomUUID();
  let connected = false;
  host.addEventListener('message', ({ data }) => {
    if (data.type === 'state' && data.data?.root === root) {
      if (data.data.saved === false) {
        connected = true;
        live.resolve();
      } else if (connected) saved.resolve(data.data);
      else host.postMessage({ type: 'detail', selector: data.selector, request: 1, generation, id, revision });
    } else if (data.type === 'lookup') detail.resolve(data);
  });
  host.setPreference('wrap', '0');
  host.postMessage({ type: 'observe', root: '' });
  const reply = await detail.promise;
  assert.equal(reply.generation, generation);
  assert.equal(reply.data.content, content);
  // No edit advances the event sequence. Both authority changes must still arrive.
  run('request', JSON.stringify({ op: 'read', root, id }));
  await live.promise;
  run('stop');
  assert.equal((await saved.promise).liveUnavailable, true);
  const replacement = await browserHost();
  assert.equal(replacement.preferences.wrap, '0');
  const fresh = Promise.withResolvers();
  replacement.addEventListener('message', ({ data }) => {
    if (data.type === 'state' && data.data?.root === root) fresh.resolve();
  });
  replacement.postMessage({ type: 'observe', root: '' });
  await Promise.all([retired.promise, fresh.promise]);
  console.log('Verified saved lookup, reconnect, service loss, preferences and tab replacement.');
}
const deadline = setTimeout(() => failure.reject(new Error('Viewer checks timed out')), 45000);
try {
  await Promise.race([verify(), failure.promise]);
} finally {
  clearTimeout(deadline);
  if (viewer?.kill()) await once(viewer, 'close');
  try { run('stop'); }
  finally { rmSync(dir, { recursive: true, force: true }); }
}

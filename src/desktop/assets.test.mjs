import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFileSync, readdirSync} from 'node:fs';
import {basename} from 'node:path';
import test from 'node:test';

test('WebView2 redistributables match the documented package files', () => {
  const dir = new URL('./webview2/', import.meta.url);
  const guide = readFileSync(new URL('./README.md', import.meta.url), 'utf8');
  const rows = guide.matchAll(/\| `([^`]+\.dll)` \| `([a-f0-9]{64})` \|/g);
  const files = ['LICENSE.txt'];
  for (const [, path, digest] of rows) {
    const name = basename(path);
    files.push(name);
    const bytes = readFileSync(new URL(name, dir));
    assert.equal(createHash('sha256').update(bytes).digest('hex'), digest, name);
  }
  assert.equal(files.length, 4);
  assert.deepEqual(readdirSync(dir).sort(), files.sort());
});

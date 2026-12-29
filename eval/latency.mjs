// Same small area, same relevant note, increasingly many unrelated records.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';

const persistent = process.argv[2] === '--persistent';

async function measure(binary, edits) {
  const dir = mkdtempSync(join(tmpdir(), 'propolis-latency-'));
  const options = { cwd: dir, windowsHide: true, timeout: 180_000,
    env: { ...process.env, PROPOLIS_NO_UI: '1', PROPOLIS_WORKSPACE_SESSION_DIR: join(dir, '.registry') } };
  const args = ['agent', '--project', dir];
  if (!persistent) args.push('--memory');
  const child = spawn(resolve(binary), args, { ...options, stdio: ['pipe', 'pipe', 'inherit'] });
  const done = once(child, 'close');
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity })[Symbol.asyncIterator]();
  async function send(body) {
    child.stdin.write(JSON.stringify(body) + '\n');
    const { value } = await lines.next();
    const reply = JSON.parse(value);
    assert.notEqual(reply.status, 'error', reply.error);
    return reply;
  }
  try {
    await send({ op: 'open', objective: 'Sample question' });
    let note = await send({ op: 'write', area: 'Parity', title: 'Relevant note', content: 'Check the parity.' });
    let dependent;
    if (edits) dependent = await send({ op: 'write', content: 'Uses the note.', inputs: [note.id] });
    let n = 0;
    for (const size of [10, 100, 1000]) {
      while (n < size) await send({ op: 'write', area: 'Other', title: 'Other ' + (++n), content: 'x'.repeat(256) });
      for (const op of edits ? ['editTitle', 'editContent'] : ['context', 'read']) {
        const durations = [];
        let result;
        for (let i = -3; i < 20; i++) {
          const field = op === 'editTitle' ? 'title' : 'content';
          const request = edits
            ? { op: 'edit', id: note.id, revision: note.revision, [field]: 'Case ' + note.revision }
            : op === 'context' ? { op, area: 'Parity' } : { op, id: note.id };
          const start = performance.now();
          result = await send(request);
          if (i >= 0) durations.push(performance.now() - start);
          if (!edits) continue;
          assert.equal(result.revision, note.revision + 1);
          if (op === 'editTitle') {
            assert.equal(result.version, note.version);
            assert.deepEqual(result.invalidated ?? [], []);
          } else {
            assert.deepEqual(result.invalidated, [dependent.id]);
            // Refresh the input outside the timer so every edit invalidates live work.
            dependent = await send({ op: 'edit', id: dependent.id, revision: dependent.revision,
              links: [{ rel: 'input', id: note.id, revision: result.revision }] });
          }
          note = result;
        }
        const response = JSON.stringify(result);
        assert.match(response, /@1\b/);
        durations.sort((a, b) => a - b);
        console.log(JSON.stringify({ binary, persistent, unrelated: n, op, bytes: Buffer.byteLength(response),
          medianMs: (durations[9] + durations[10]) / 2, p95Ms: durations[18] }));
      }
    }
  } finally {
    child.stdin.end();
    try { assert.equal((await done)[0], 0); }
    finally {
      if (persistent) execFileSync(resolve(binary), ['stop', '--project', dir], options);
      rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
    }
  }
}

const binaries = process.argv.slice(persistent ? 3 : 2);
assert.ok(binaries.length, 'Pass one or more paths to Propolis binaries');
for (const binary of binaries) {
  await measure(binary, false);
  await measure(binary, true);
}

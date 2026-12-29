// Run with real release binaries. All projects and registries are private
// fixtures, including the copy used to check downgrade behavior.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { seedQuestion } from '../eval/run.mjs';

assert.equal(process.argv.length, 4, 'Pass a 0.3.0 executable followed by the candidate');
const [old, current] = process.argv.slice(2).map(p => resolve(p));
const base = mkdtempSync(join(tmpdir(), 'propolis-upgrade-'));
const project = join(base, 'project');
const backup = join(base, 'backup');
const env = { ...process.env, PROPOLIS_NO_UI: '1', PROPOLIS_WORKSPACE_SESSION_DIR: join(base, 'sessions') };
function invoke(exe, args, input) {
  // An auto-started Windows service can still be exiting after acknowledging
  // stop. Do not let it inherit a working directory inside the fixture.
  const p = spawnSync(exe, args, { cwd: tmpdir(), env, input, windowsHide: true, encoding: 'utf8', timeout: 60000 });
  if (p.error) throw p.error;
  return p;
}
function call(exe, dir, data) {
  const p = invoke(exe, ['--project', dir, ...(data ? ['request', '-'] : ['stop'])], JSON.stringify(data));
  assert.equal(p.status, 0, p.stderr || p.stdout);
  const r = JSON.parse(p.stdout);
  assert.notEqual(r.status, 'error', r.error);
  return r;
}
const stop = (exe, dir) => call(exe, dir);
try {
  mkdirSync(project);
  assert.equal(invoke(old, ['--version']).stdout.trim(), 'propolis 0.3.0');
  const prompt = 'Prove the following identity for each natural number. ∀ n, n = n.\n'.repeat(32);
  const goal = '∀ n : Nat, n = n';
  let question;
  const body = 'Original proof attempt. '.repeat(512);
  const read = { op: 'read', id: '@1', detail: true };
  try {
    question = seedQuestion(q => call(old, project, q), { prompt, goal });
    assert.equal(call(old, project, { ...read, id: question.root }).content, prompt);
    call(old, project, { op: 'create', kind: 'note', content: body });
    assert.equal(call(old, project, read).content, body);
    // v0.3 treated even a title-only claim as an editorial label. Both
    // deductions remain current there despite the changed hypothesis.
    const save = data => call(old, project, { op: 'write', ...data }).id;
    assert.equal(save({ title: 'n > 5' }), '@2');
    assert.equal(save({ inputs: ['@2'], content: 'Therefore n > 4' }), '@3');
    assert.equal(save({ inputs: ['@3'], content: 'Therefore n > 3' }), '@4');
    const changed = call(old, project, { op: 'edit', id: '@2', revision: 1, title: 'n > 2' });
    assert.equal(changed.version, 1);
  } finally { stop(old, project); }
  cpSync(project, backup, { recursive: true });
  try {
    const initial = call(current, project, { ...read, id: question.root, revision: 1 });
    assert.equal(initial.content, prompt);
    assert.equal(initial.formal, goal);
    assert.equal(call(current, project, read).content, body);
    const record = (id, revision) => call(current, project, { ...read, id, revision });
    assert.equal(record('@2', 1).title, 'n > 5');
    assert.equal(record('@2', 2).version, 1);
    assert.equal(record('@3').stale, true);
    assert.equal(record('@4').stale, true);
    const pin = { root: question.root, id: '@2', revision: record('@2').revision };
    const reviewed = call(current, project, { op: 'write', id: '@3', revision: 1,
      content: 'Therefore n > 1', links: [{ ...pin, rel: 'input' }] });
    assert.equal(reviewed.stale, false);
    assert.equal(record('@4').stale, true);
    call(current, project, { op: 'write', id: '@1', revision: 1, append: 'After migration.' });
  } finally { stop(current, project); }
  // A new schema must never be silently rewritten by the old executable.
  const downgrade = invoke(old, ['--project', project, 'request', '-'], JSON.stringify(read));
  assert.notEqual(downgrade.status, 0);
  assert.match(downgrade.stdout + downgrade.stderr, /newer Propolis/i);
  try {
    assert.equal(call(old, backup, read).content, body);
    assert.equal(call(current, project, { ...read, revision: 1 }).content, body);
    assert.ok(call(current, project, read).content.endsWith('After migration.'));
  } finally {
    stop(old, backup);
    stop(current, project);
  }
  console.log('Migration, stale dependencies, historical objects, downgrade refusal and 0.3 backup verified.');
} finally {
  rmSync(base, { recursive: true, force: true, maxRetries: 5 });
}

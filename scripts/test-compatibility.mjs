// Use the published reader and the real offline update path in a disposable installation.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';

const [current, baseline] = process.argv.slice(2);
const dir = mkdtempSync(join(tmpdir(), 'propolis-compat-'));
const exe = join(dir, basename(current));
const previous = join(dir, '.propolis.previous');
const receipt = join(dir, '.propolis.rollback');
const hash = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const options = {
  cwd: tmpdir(), windowsHide: true, encoding: 'utf8', timeout: 90_000,
  env: { ...process.env, HOME: dir, USERPROFILE: dir, PROPOLIS_NO_UI: '1',
    PROPOLIS_WORKSPACE_SESSION_DIR: join(dir, 'registry') },
};
function run(project, args, status = 0) {
  const child = spawnSync(exe, ['--project', project, ...args], options);
  if (child.error) throw child.error;
  assert.equal(child.status, status, child.stderr + child.stdout);
  return child.stdout.trim();
}

try {
  copyFileSync(current, exe);
  copyFileSync(baseline, previous);
  chmodSync(previous, 0o755);
  writeFileSync(receipt, hash(previous) + ' ' + hash(exe));
  const rollback = ['update', '--rollback'];
  const project = join(dir, 'historical workspace');
  run(project, ['restore', resolve('tests/fixtures/evidence-v2.prop'), project]);
  const before = run(project, ['history-digest']);
  assert.match(before, /^[a-f0-9]{64}$/);
  run(project, rollback);
  assert.equal(run(project, ['--version']), 'propolis 0.5.0');
  const archive = join(dir, 'old.prop');
  run(project, ['pack', '--output', archive]);
  run(project, rollback);
  assert.equal(hash(exe), hash(current));
  const restored = join(dir, 'restored');
  run(restored, ['restore', archive, restored]);
  assert.equal(run(restored, ['history-digest']), before);

  for (const [name, witness] of [
    ['neutral', '"witness":1'],
    ['precision', '"tag":"counterexample","witness":1237940039285380274899124225'],
  ]) {
    const work = join(dir, name);
    try {
      const { root } = JSON.parse(run(work, ['open', name]));
      // Preserve the exact literal outside JavaScript's Number range.
      run(work, ['request', `{"op":"write","kind":"program","inputs":["${root}"],"scope":"one case","language":"python","content":"print(0)",${witness}}`]);
    } finally {
      run(work, ['stop']);
    }
    const history = run(work, ['history-digest']);
    const files = [exe, previous, receipt];
    const intact = files.map(hash);
    const refusal = JSON.parse(run(work, rollback, 1));
    assert.match(refusal.error, /Cannot switch to Propolis 0\.5\.0/);
    if (name === 'precision') assert.match(refusal.error, /change the saved research history/);
    assert.deepEqual(files.map(hash), intact);
    assert.equal(run(work, ['history-digest']), history);
  }
  console.log('v0.5.0 round trip and both incompatible downgrades passed');
} finally {
  rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
}

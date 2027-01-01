import assert from 'node:assert/strict';
import { test } from 'node:test';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { certify, replay, run } from './run.mjs';
import { score } from './score.mjs';
import { tasks } from './tasks.mjs';
import { activity } from './trace.mjs';

test('only observed, on-target research calls establish treatment use', () => {
  const root = 'trial-id';
  const read = { agent: 1, op: 'read', root, ok: true };
  const starts = [{ agent: 1 }, { agent: 2 }];
  const measure = (...calls) => activity({ root, trace: [...starts, ...calls] }, 'binary', 2);
  const context = { ...read, agent: 2, op: 'context' };
  assert.deepEqual(measure(read, context), { requests: 2, failures: 0, reached: 2, complete: false });
  assert.deepEqual(measure(read, { ...context, ok: false }),
    { requests: 2, failures: 1, reached: 1, complete: false });
  assert.throws(() => measure(read, context, {agent:1, location:'files', root:null}), /Contaminated/);
  assert.throws(() => measure(read), /Missing Propolis activity/);
  assert.throws(() => measure(read, { ...context, op: 'guide' }), /Missing Propolis activity/);
  assert.throws(() => measure(read, { ...context, root: 'other' }), /Wrong investigation/);
  assert.throws(() => activity({ root: null, trace: [...starts, read] }, null, 2), /files trial/);
  assert.throws(() => activity({ root, trace: [...starts, read, context], usage: { toolCalls: 0 } },
    'binary', 2), /zero tool calls/);
});

test('each pilot category has six distinct cases', () => {
  assert.equal(new Set(tasks.map(t => t.id)).size, 24);
  for (const group of ['lean', 'prose', 'witness', 'resume']) {
    assert.equal(tasks.filter(t => t.group === group).length, 6);
  }
});

test('independent witness graders enforce format, domain and mathematical conditions', () => {
  const pairs = {
    'two-cubes': [[1, 12, 9, 10], [1, 12, 12, 1]],
    'equal-powers': [[0, 3, 5, 6, 9, 10, 12, 15], [0, 1, 2, 3, 4, 5, 6, 7]],
    distances: [[[0, 1, 4, 10, 12, 17], [0, 1, 8, 11, 13, 17]], [[0, 1, 4, 10, 12, 17], [0, 5, 7, 13, 16, 17]]],
    involutions: [[[1, 0, 0, -1], [0, 1, 1, 0]], [[1, 0, 0, -1], [1, 0, 0, 1]]],
    permutation: [[3, 2, 1, 6, 5, 4, 9, 8, 7], [1, 2, 3, 4, 5, 6, 7, 8, 9]],
    progression: [[0, 1, 3, 4, 9, 10, 12, 13], [0, 1, 2, 3, 4, 5, 6, 7]],
  };
  for (const task of tasks.filter(t => t.test)) {
    const [valid, invalid] = pairs[task.id];
    assert.equal(task.test(valid), true, task.id);
    for (const bad of [invalid, null, {}, [null], [1, 2, 3], valid.map(String)]) {
      assert.equal(task.test(bad), false, task.id);
    }
  }
});

const settings = { model: 'offline-test', effort: 'test', tools: [], agents: 1, maxUsd: 1, timeoutMs: 15000 };
const adapter = [process.execPath, '-e', `
  const fs = require('fs');
  const { binary, root, prompt, settings, tracePath } = JSON.parse(fs.readFileSync(0, 'utf8'));
  if (settings.model !== 'offline-test' || fs.existsSync('contamination')) process.exit(2);
  const log = event => fs.appendFileSync(tracePath, JSON.stringify({ agent: 1, ...event }) + '\\n');
  log({});
  fs.writeFileSync('contamination', '');
  if (prompt.startsWith('Continue')) {
    if (binary) {
      const r = require('node:child_process').execFileSync(binary, ['request', '-'], {
        input: JSON.stringify({ op: 'read', root, id: '@2' })
      });
      const reply = JSON.parse(r);
      log({ op: 'read', root: reply.root, ok: reply.status !== 'error' });
      if (reply.status !== 'stale') process.exit(3);
    } else if (!fs.readFileSync('research.txt', 'utf8').includes('@1 r2')) process.exit(4);
  }
  const answer = prompt.includes('a³') ? [1, 12, 9, 10] : 'Blinded candidate';
  log({location: binary ? 'propolis' : 'files', root,
    sha256: require('node:crypto').createHash('sha256').update(JSON.stringify(answer)).digest('hex')});
  console.log(JSON.stringify({ answer, usage: { usd: 0.1, inputTokens: 2, outputTokens: 3, cachedTokens: 1, toolCalls: binary ? 1 : 0 } }));
`];

function output(t) {
  const dir = mkdtempSync(join(tmpdir(), 'propolis-fixture-'));
  t.after(() => rmSync(dir, { recursive: true, force: true, maxRetries: 5 }));
  return join(dir, 'study');
}

test('a broken arm prevents all model calls before the first trial', t => {
  const dir = output(t);
  const broken = dir + '.exe';
  const marker = dir + '.started';
  writeFileSync(broken, '');
  const probe = [process.execPath, '-e', "require('node:fs').writeFileSync(process.argv[1], '')", marker];
  assert.throws(() => run({ adapter: probe, settings, arms: { files: null, broken }, only: ['roots'] }, dir),
    error => error.message === 'Cannot prepare roots using ' + broken);
  assert.equal(existsSync(marker), false);
  assert.equal(existsSync(dir), false);
});

test('matched attempts use fresh projects, anonymous review and complete pairs', t => {
  const dir = output(t);
  run({ adapter, settings, arms: { files: null, repeat: null }, only: ['roots', 'two-cubes'], repeats: 2 }, dir);
  const reviews = JSON.parse(readFileSync(join(dir, 'review.json')));
  assert.equal(reviews.length, 4);
  for (const r of reviews) {
    assert.deepEqual(Object.keys(r), ['id', 'prompt', 'history', 'answer', 'verdict']);
    r.verdict = 'fail';
  }
  assert.throws(() => score(dir), /blind grade/);
  writeFileSync(join(dir, 'review.json'), JSON.stringify(reviews));
  const result = score(dir);
  assert.equal(result.byArm.files.accepted, 2);
  assert.equal(result.byArm.files.total, 4);
  assert.equal(result.byArm.files.input, 8);
  assert.equal(result.byArm.files.propolisRequests, 0);
  assert.equal(result.byArm.files.medianAcceptedUsd, 0.1);
  assert.deepEqual(result.paired[0].interval95, [0, 0]);
  assert.equal(result.paired[0].tasks, 2);
  writeFileSync(join(dir, 'review.json'), JSON.stringify(reviews.slice(1)));
  assert.throws(() => score(dir), /blind grade/);
  const trials = join(dir, 'private.jsonl');
  const rows = readFileSync(trials, 'utf8').trim().split('\n');
  const invalid = rows.map(JSON.parse);
  delete invalid[0].trace;
  writeFileSync(trials, invalid.map(row => JSON.stringify(row)).join('\n'));
  assert.throws(() => score(dir), /Missing trusted adapter trace/);
  writeFileSync(trials, rows.slice(1).join('\n'));
  assert.throws(() => score(dir), /Incomplete run/);
  writeFileSync(trials, [...rows.slice(1), rows[1]].join('\n'));
  assert.throws(() => score(dir), /Duplicate trial/);
});

test('budget overruns cannot count as correct', t => {
  const dir = output(t);
  run({ adapter, settings: { ...settings, maxUsd: 0.05 }, arms: { a: null, b: null }, only: ['two-cubes'] }, dir);
  assert.equal(score(dir).byArm.a.verdicts['over-budget'], 1);
  assert.equal(score(dir).byArm.a.accepted, 0);
});

test('a slow certification waits for the same job and grades its exact revision', () => {
  const requests = [];
  const result = certify(q => {
    requests.push(q);
    if (q.op === 'check') return { status: 'running', job: { id: 'abc' }, id: '@1', revision: 1 };
    if (q.op === 'job') return { status: 'finished' };
    return { status: 'replayed' };
  }, 'goal', 2, 'trivial');
  assert.equal(result.status, 'replayed');
  assert.deepEqual(requests.map(q => q.op), ['check', 'job', 'read']);
  assert.deepEqual(requests[0].links, [{ rel: 'proves', id: 'goal', revision: 2 }]);
  assert.equal(requests[1].root, 'goal');
  assert.equal(requests[1].job, 'abc');
  assert.equal(requests[1].wait, true);
  assert.ok(requests[1].waitMs > requests[0].timeoutMs);
  assert.deepEqual(requests[2], { op: 'read', root: 'goal', id: '@1', revision: 1, detail: true });
});

test('missing and interrupted traces preserve the other trials', t => {
  const dir = output(t);
  const broken = [process.execPath, '-e', `
    const fs = require('node:fs');
    const { tracePath, prompt } = JSON.parse(fs.readFileSync(0, 'utf8'));
    if (prompt.startsWith('Continue')) fs.writeFileSync(tracePath, '{"agent":1}\\n{');
  `];
  run({ adapter: broken, settings, arms: { a: null, b: null }, only: ['roots','two-cubes'] }, dir);
  const { byArm, paired } = score(dir);
  assert.equal(byArm.a.verdicts['invalid-trace'], 2);
  assert.equal(byArm.a.propolisErrors, null);
  assert.equal(paired[0].excludedPairs, 2);
  assert.equal(paired[0].gain, null);
});

test('timeouts retain actual calls and failures while invalid repeats drop out of both arms', t => {
  const dir = output(t);
  run({ adapter, settings, arms: { files: null, cli: null }, only: ['two-cubes'], repeats: 2 }, dir);
  const design = join(dir, 'design.json');
  const plan = JSON.parse(readFileSync(design));
  plan.binaries.cli = 'fixture';
  writeFileSync(design, JSON.stringify(plan));
  const trials = join(dir, 'private.jsonl');
  const rows = readFileSync(trials, 'utf8').trim().split('\n').map(JSON.parse);
  const root = 'trial-id';
  const trace = [{ agent: 1 }, { agent: 1, op: 'read', root, ok: true }, { agent: 1, op: 'check', root, ok: false }];
  for (const row of rows) {
    if (row.arm === 'cli') Object.assign(row, { root, verdict: 'timeout', trace, usage: undefined, answer: undefined });
    else if (row.repeat === 2) row.verdict = 'adapter-error';
  }
  writeFileSync(trials, rows.map(r => JSON.stringify(r)).join('\n'));
  const { byArm, paired } = score(dir);
  assert.equal(byArm.cli.propolisRequests, 4);
  assert.equal(byArm.cli.propolisErrors, 2);
  assert.equal(byArm.cli.agentSessionsWithPropolis, 2);
  assert.equal(byArm.cli.usd, null);
  assert.equal(byArm.files.unmeasuredTrials, 1);
  assert.equal(paired[0].excludedPairs, 1);
  assert.equal(paired[0].gain, -1);
  // The observed work still counts when a second agent never started, but
  // a one-agent run cannot be compared with a two-agent team.
  plan.settings.agents = 2;
  writeFileSync(design, JSON.stringify(plan));
  for (const row of rows.filter(r => r.arm === 'files')) row.trace.unshift({ agent: 2 });
  writeFileSync(trials, rows.map(r => JSON.stringify(r)).join('\n'));
  const partial = score(dir);
  assert.equal(partial.byArm.cli.propolisErrors, 2);
  assert.equal(partial.paired[0].excludedPairs, 2);
  assert.equal(partial.paired[0].gain, null);
});

test('nonzero adapter exit is distinct from a damaged trace', t => {
  const dir = output(t);
  const reported = [process.execPath, '-e', adapter[2] + '\nprocess.exitCode = 3'];
  run({ adapter: reported, settings,
    arms: { a: null, b: null }, only: ['two-cubes'] }, dir);
  const summary = score(dir).byArm.a;
  assert.equal(summary.verdicts['adapter-error'], 1);
  assert.equal(summary.accepted, 0);
  assert.equal(summary.usd, 0.1);
});

const bin = process.env.PROPOLIS_EVAL_BIN;
test('live project restarts preserve evidence and a stale dependency', { skip: !bin }, t => {
  const dir = output(t);
  run({ adapter, settings: { ...settings, timeoutMs: 120000 }, arms: { files: null, cli: bin }, only: ['roots'] }, dir);
  const reviews = JSON.parse(readFileSync(join(dir, 'review.json')));
  for (const r of reviews) r.verdict = 'fail';
  writeFileSync(join(dir, 'review.json'), JSON.stringify(reviews));
  const result = score(dir);
  assert.equal(result.byArm.cli.propolisRequests, 1);
  assert.equal(result.byArm.cli.agentSessionsWithPropolis, 1);
  assert.equal(result.byArm.files.propolisRequests, 0);
});

test('trusted Lean checker rejects gaps and accepts an exact proof', { skip: !bin }, () => {
  const task = tasks.find(t => t.id==='iteration');
  assert.equal(replay(task, 'sorry', resolve(bin)), 'fail');
  assert.equal(replay(task, 'intro f h a b eq\nrw [← h a, ← h b, eq]', resolve(bin)), 'pass');
});

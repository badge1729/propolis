// Run one trusted adapter in an entirely new directory for each matched trial.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { appendFileSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { tasks } from './tasks.mjs';
import { activity, Contamination } from './trace.mjs';

const digest = data => createHash('sha256').update(data).digest('hex');
const toolchain = new URL('../lean-toolchain', import.meta.url);

function project(bin, work) {
  const trial = mkdtempSync(join(tmpdir(), 'propolis-trial-'));
  const dir = join(trial, 'project');
  mkdirSync(dir);
  const options = { cwd: dir, encoding: 'utf8', timeout: 240_000, windowsHide: true,
    env: { ...process.env, PROPOLIS_NO_UI: '1', PROPOLIS_WORKSPACE_SESSION_DIR: join(trial, '.registry') } };
  const call = (...argv) => JSON.parse(execFileSync(bin, ['--project', dir, ...argv], options));
  const send = body => JSON.parse(execFileSync(bin, ['--project', dir, 'request', '-'],
    { ...options, input: JSON.stringify(body) }));
  try {
    copyFileSync(toolchain, join(dir, 'lean-toolchain'));
    return work({ dir, call, send, options });
  } finally {
    try { if (bin) call('stop'); }
    finally { rmSync(trial, { recursive: true, force: true, maxRetries: 5 }); }
  }
}

// Use one initial revision in both the v0.3 baseline and the candidate.
// Prompts are full documents, never command-line arguments or sidebar labels.
export function seedQuestion(send, { prompt, goal }) {
  const question = send({ op: 'write', objective: 'Research question', content: prompt, formal: goal });
  assert.ok(question.root);
  assert.equal(question.revision, 1);
  return question;
}

function prepareProject(task, bin, { dir, call, send }) {
  const root = bin ? seedQuestion(send, task).root : null;
  if (task.history) {
    const [old, inference, fact, current] = task.history;
    const records = [
      { title: 'Statement', content: old },
      { title: 'Deduction', content: inference, inputs: ['@1'] },
      { title: 'Observation', content: fact },
    ];
    if (bin) {
      records.forEach((row, i) => assert.equal(send({ op: 'write', root, ...row }).id, '@' + (i + 1)));
      assert.equal(send({ op: 'edit', root, id: '@1', revision: 1, content: current }).revision, 2);
      call('stop'); // The agent must resume from durable state.
    } else {
      const lines = records.map((r, i) => '@' + (i + 1) + ' r1 ' + r.title + ' ' + r.content + (r.inputs ? ' (uses @1 r1)' : ''));
      writeFileSync(join(dir, 'research.txt'), [...lines, '@1 r2 Statement ' + current].join('\n'));
    }
  }
  return root;
}

// A wait can expire while Lean is healthy. Follow the original job and
// inspect the exact proof it checked, without submitting a second attempt.
export function certify(send, root, revision, content) {
  const proof = send({
    op: 'check', root, links: [{ rel: 'proves', id: root, revision }], content, certify: true, detail: true,
    waitMs: 60_000, timeoutMs: 180_000,
  });
  if (!['pending', 'queued', 'starting', 'running', 'checking'].includes(proof.status)) return proof;
  assert.ok(proof.job?.id, 'Missing certification job');
  send({ op: 'job', root, job: proof.job.id, wait: true, waitMs: 210_000 });
  return send({ op: 'read', root, id: proof.id, revision: proof.revision, detail: true });
}

// Always grade against the evaluator's target and a fresh, separate project.
export function replay(task, answer, checker) {
  return project(checker, ({ send }) => {
    const { root, revision } = seedQuestion(send, task);
    const proof = certify(send, root, revision, answer);
    if (proof.status !== 'replayed') {
      assert.ok(['repair', 'open', 'draft'].includes(proof.status), 'Checker failure: ' + (proof.check?.error ?? proof.status));
      return 'fail';
    }
    const exported = send({ op: 'export', root, id: proof.id, revision: proof.revision });
    const v = exported.verification;
    return v?.target === root && v.root && v.direction === 'proves' && v.freshReplay &&
      v.kernelReplay && exported.source ? 'pass' : 'wrong-target';
  });
}

function adapterOutput(stdout) {
  const { answer, usage } = JSON.parse(stdout);
  assert.notEqual(answer, undefined, 'Missing answer');
  assert.ok(Number.isFinite(usage.usd) && usage.usd >= 0, 'Invalid cost');
  const counts = ['inputTokens', 'outputTokens', 'cachedTokens', 'toolCalls'];
  for (const key of ['recoveryTokens', 'repeatedFailures']) if (key in usage) counts.push(key);
  for (const key of counts) {
    assert.ok(Number.isSafeInteger(usage[key]) && usage[key] >= 0, 'Missing or invalid ' + key);
  }
  if ('checksMs' in usage) {
    assert.ok(Array.isArray(usage.checksMs) && usage.checksMs.every(n => Number.isFinite(n) && n >= 0));
  }
  return { answer, usage };
}

function trial(task, bin, config) {
  const { adapter, settings, checker } = config;
  const result = project(bin, workspace => {
    const root = prepareProject(task, bin, workspace);
    const tracePath = join(workspace.dir, '..', 'trace.jsonl');
    const request = { settings, prompt: task.prompt, binary: bin, root, tracePath };
    const start = performance.now();
    const [command, ...args] = adapter;
    const child = spawnSync(command, args, { ...workspace.options, input: JSON.stringify(request),
      timeout: settings.timeoutMs, killSignal: 'SIGKILL' });
    const elapsedMs = performance.now() - start;
    const timedOut = child.error?.code === 'ETIMEDOUT';
    if (child.error && !timedOut) throw child.error;
    const trial = { root, elapsedMs, trace: [] };
    // A timeout or a rejected trace does not erase usage already returned by the provider.
    let outputError;
    try { Object.assign(trial, adapterOutput(child.stdout)); }
    catch (error) { outputError = error.message; }
    if (!timedOut && child.status !== 0) {
      return { ...trial, verdict: 'adapter-error', reason: `Adapter exited with ${child.signal ?? child.status}` };
    }
    try {
      const lines = readFileSync(tracePath, 'utf8').trim().split(/\r?\n/);
      for (const [i, line] of lines.entries()) {
        try { trial.trace.push(JSON.parse(line)); }
        catch (error) {
          if (!timedOut || !i || i < lines.length - 1) throw error;
          // The timeout interrupted the final append. Count only complete records.
          trial.truncatedTrace = true;
        }
      }
      if (timedOut) trial.verdict = 'timeout';
      else if (outputError) return { ...trial, verdict: 'adapter-error', reason: outputError };
      const observed = activity(trial, bin, settings.agents);
      if (timedOut) return trial;
      if (trial.usage.usd > settings.maxUsd) trial.verdict = 'over-budget';
      else if (elapsedMs > settings.timeoutMs) trial.verdict = 'timeout';
      else if (bin && observed.reached < settings.agents) trial.verdict = 'workspace-failed';
      else if (trial.answer === null) trial.verdict = 'unsolved';
      else if (!observed.complete) trial.verdict = 'incomplete';
      return trial;
    } catch (error) {
      return { ...trial, verdict: error instanceof Contamination ? 'contaminated' : 'invalid-trace',
        reason: error.message };
    }
  });
  if (result.verdict) return result;
  const { answer } = result;
  if (task.test) result.verdict = task.test(answer) ? 'pass' : 'fail';
  else if (typeof answer !== 'string' || !answer.trim()) result.verdict = 'fail';
  else result.verdict = task.goal ? replay(task, answer, resolve(checker)) : 'review';
  return result;
}

// Check the complete design before spending a model call. Each trial
// starts from a fresh project after these fixtures have been removed.
export function preflight(selected, binaries, checker) {
  for (const task of selected) {
    const targets = new Set(Object.values(binaries));
    if (task.goal) targets.add(resolve(checker));
    for (const bin of targets) {
      try {
        project(bin, workspace => {
          const root = prepareProject(task, bin, workspace);
          if (!bin) return;
          const saved = workspace.send({ op: 'read', root, id: root, revision: 1, detail: true });
          assert.equal(saved.content, task.prompt);
          if (task.goal) assert.equal(saved.formal, task.goal);
        });
      } catch (cause) {
        throw new Error('Cannot prepare ' + task.id + ' using ' + (bin ?? 'files'), { cause });
      }
    }
  }
}

export function run(config, output) {
  const { adapter, settings, arms, only, repeats = 1, seed = 1, checker } = config;
  assert.ok(Array.isArray(adapter) && adapter.length && adapter.every(x => typeof x === 'string'));
  assert.ok(settings.model && settings.effort && Array.isArray(settings.tools));
  assert.ok(Number.isInteger(settings.timeoutMs) && settings.timeoutMs > 0);
  assert.ok(Number.isFinite(settings.maxUsd) && settings.maxUsd > 0);
  assert.ok(Number.isInteger(settings.agents) && settings.agents > 0);
  assert.ok(Number.isInteger(repeats) && repeats > 0);
  assert.ok(only === undefined || Array.isArray(only), 'Expected an array of task IDs');
  const selected = only ? tasks.filter(t => only.includes(t.id)) : tasks;
  assert.ok(selected.length && (!only || selected.length === only.length), 'Invalid task selection');
  if (selected.some(t => t.goal)) assert.ok(checker, 'Set checker to a trusted fixed Propolis evaluator');
  const conditions = Object.keys(arms);
  assert.ok(conditions.length >= 2, 'Provide at least two arms');
  const binaries = Object.fromEntries(conditions.map(c => [c, arms[c] === null ? null : resolve(arms[c])]));
  const plan = [];
  for (const task of selected) for (let repeat = 1; repeat <= repeats; repeat++) {
    for (const arm of conditions) plan.push({ task: task.id, group: task.group, arm, repeat });
  }
  for (const row of plan) row.order = digest(JSON.stringify([seed, row]));
  plan.sort((a, b) => a.order.localeCompare(b.order));
  const files = [...new Set([...Object.values(binaries), checker].filter(Boolean))];
  const hashes = Object.fromEntries(files.map(file => [file, digest(readFileSync(file))]));
  preflight(selected, binaries, checker);
  const meta = { seed, repeats, settings, binaries, checker, hashes, tasks: selected.map(t => t.id),
    suite: digest(readFileSync(new URL('./tasks.mjs', import.meta.url))), lean: readFileSync(toolchain, 'utf8').trim() };
  mkdirSync(output, { mode: 0o700 });
  writeFileSync(join(output, 'design.json'), JSON.stringify(meta, null, 2));
  const review = [];
  for (const { order, ...row } of plan) {
    const task = selected.find(t => t.id === row.task);
    const result = trial(task, binaries[row.arm], config);
    const id = randomUUID();
    appendFileSync(join(output, 'private.jsonl'), JSON.stringify({ id, ...row, ...result }) + '\n');
    if (result.verdict === 'review') {
      review.push({ id, prompt: task.prompt, history: task.history, answer: result.answer, verdict: null });
    }
  }
  review.sort((a, b) => a.id.localeCompare(b.id));
  writeFileSync(join(output, 'review.json'), JSON.stringify(review, null, 2));
}

if (import.meta.main) run(JSON.parse(readFileSync(process.argv[2], 'utf8')), process.argv[3]);

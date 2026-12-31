import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { activity } from './trace.mjs';

function percentile(xs, p) {
  if (!xs.length) return null;
  const sorted = xs.toSorted((a, b) => a - b);
  const i = Math.ceil(xs.length * p) - 1;
  if (p === 0.5 && xs.length % 2 === 0) return (sorted[i] + sorted[i + 1]) / 2;
  return sorted[i];
}

function summarize(rows) {
  const accepted = rows.filter(r => r.verdict === 'pass');
  const metric = name => rows.every(r => Number.isFinite(r.usage?.[name]))
    ? rows.reduce((sum, r) => sum + r.usage[name], 0) : null;
  const checks = rows.flatMap(r => r.usage?.checksMs ?? []);
  return {
    total: rows.length, accepted: accepted.length,
    verdicts: Object.fromEntries(Object.entries(Object.groupBy(rows, r => r.verdict)).map(([k, v]) => [k, v.length])),
    medianMs: percentile(rows.map(r => r.elapsedMs), 0.5),
    medianAcceptedMs: percentile(accepted.map(r => r.elapsedMs), 0.5),
    medianAcceptedUsd: percentile(accepted.map(r => r.usage.usd), 0.5),
    usd: metric('usd'), input: metric('inputTokens'), output: metric('outputTokens'),
    cached: metric('cachedTokens'), calls: metric('toolCalls'),
    propolisRequests: rows.reduce((sum, r) => sum + r.activity.requests, 0),
    propolisErrors: rows.reduce((sum, r) => sum + r.activity.failures, 0),
    agentSessionsWithPropolis: rows.reduce((sum, r) => sum + r.activity.reached, 0),
    repeatedFailures: metric('repeatedFailures'), recovery: metric('recoveryTokens'),
    medianCheckMs: percentile(checks, 0.5), p95CheckMs: percentile(checks, 0.95),
  };
}

// Resample tasks as clusters. Repeated runs of a single question are correlated.
function paired(rows, base, arm) {
  const delta = [];
  for (const trials of Object.values(Object.groupBy(rows, r => r.task))) {
    const rate = name => {
      const subset = trials.filter(r => r.arm === name);
      return subset.filter(r => r.verdict === 'pass').length / subset.length;
    };
    delta.push(rate(arm) - rate(base));
  }
  const n = delta.length;
  let seed = 17;
  const samples = Array.from({ length: 2000 }, () => {
    let sum = 0;
    for (let i = 0; i < n; i++) {
      seed = seed * 16807 % 2147483647;
      sum += delta[Math.floor(n * seed / 2147483647)];
    }
    return sum / n;
  });
  return {
    base, arm, tasks: n, gain: delta.reduce((a, b) => a + b, 0) / n,
    interval95: n < 2 ? null : [percentile(samples, 0.025), percentile(samples, 0.975)],
  };
}

export function score(output) {
  const read = name => readFileSync(join(output, name), 'utf8');
  const { binaries, repeats, tasks, settings } = JSON.parse(read('design.json'));
  const rows = read('private.jsonl').trim().split(/\r?\n/).map(JSON.parse);
  const grades = JSON.parse(read('review.json'));
  const review = new Map(grades.map(r => [r.id, r.verdict]));
  assert.equal(review.size, grades.length, 'Duplicate review');
  const arms = Object.keys(binaries);
  const keys = new Set(rows.map(r => JSON.stringify([r.task, r.arm, r.repeat])));
  assert.equal(keys.size, rows.length, 'Duplicate trial');
  assert.equal(keys.size, arms.length * repeats * tasks.length, 'Incomplete run');
  for (const row of rows) {
    assert.ok(arms.includes(row.arm) && tasks.includes(row.task) &&
      Number.isInteger(row.repeat) && row.repeat > 0 && row.repeat <= repeats);
    if (['invalid-trace', 'contaminated', 'timeout'].includes(row.verdict)) {
      row.activity = { requests: 0, failures: 0, reached: 0, complete: false };
      continue;
    }
    row.activity = activity(row, binaries[row.arm], settings.agents);
    assert.ok(row.activity.complete || ['workspace-failed', 'incomplete', 'unsolved', 'over-budget'].includes(row.verdict),
      'A treatment agent never reached the investigation');
    if (row.verdict === 'review') {
      row.verdict = review.get(row.id);
      assert.ok(['pass', 'fail', 'wrong-target', 'unsolved'].includes(row.verdict), 'Missing or invalid blind grade');
      review.delete(row.id);
    }
  }
  assert.equal(review.size, 0, 'Unmatched review');
  const byArm = Object.fromEntries(arms.map(arm => {
    const trials = rows.filter(r => r.arm === arm);
    const byGroup = Object.fromEntries(Object.entries(Object.groupBy(trials, r => r.group))
      .map(([k, v]) => [k, summarize(v)]));
    return [arm, { ...summarize(trials), byGroup }];
  }));
  return { byArm, paired: arms.slice(1).map(arm => paired(rows, arms[0], arm)) };
}

if (import.meta.main) console.log(JSON.stringify(score(process.argv[2]), null, 2));

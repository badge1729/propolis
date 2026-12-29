// The trusted adapter observes tool dispatch and replies outside model access.
// Seed, shutdown and grading run outside this trace.
import assert from 'node:assert/strict';

const research = new Set([
  'open', 'context', 'search', 'read', 'write', 'run', 'check', 'finalize',
  'export', 'history', 'restore', 'graph', 'events', 'job', 'jobs', 'snapshot',
]);

export function activity({ root, trace, usage }, binary, agents) {
  assert.ok(binary ? typeof root === 'string' && root.length : root === null, 'Wrong trial root');
  assert.ok(Array.isArray(trace), 'Missing trusted adapter trace');
  const started = new Set(), attempted = new Set(), reached = new Set();
  let requests = 0, failures = 0;
  for (const event of trace) {
    const { agent, op, ok } = event;
    assert.ok(Number.isInteger(agent) && agent >= 1 && agent <= agents, 'Unknown agent slot');
    if (!Object.hasOwn(event, 'op')) {
      assert.ok(Object.keys(event).length === 1 && !started.has(agent), 'Invalid agent start');
      started.add(agent);
      continue;
    }
    assert.ok(binary, 'Propolis request in files trial');
    assert.ok(started.has(agent), 'Request before agent start');
    assert.ok(typeof op === 'string' && op && typeof ok === 'boolean' &&
      Object.keys(event).length === 4 && Object.hasOwn(event, 'root'), 'Malformed tool trace');
    assert.ok(event.root === null || event.root === root, 'Wrong investigation');
    requests++;
    if (!ok) failures++;
    if (!research.has(op)) continue;
    assert.equal(event.root, root, 'Missing investigation on research request');
    attempted.add(agent);
    if (ok) reached.add(agent);
  }
  assert.equal(started.size, agents, 'Missing agent start');
  if (binary) {
    assert.equal(attempted.size, agents, 'Missing Propolis activity for a treatment agent');
    if (usage) assert.ok(usage.toolCalls > 0, 'Trace contradicts zero tool calls');
  }
  return { requests, failures, reached: reached.size, complete: !binary || reached.size === agents };
}

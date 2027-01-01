// The trusted adapter observes tool dispatch and replies outside model access.
// Seed, shutdown and grading run outside this trace.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';

export class Contamination extends Error {}

const research = new Set([
  'open', 'context', 'search', 'read', 'write', 'run', 'check', 'finalize',
  'export', 'history', 'restore', 'graph', 'events', 'job', 'jobs', 'snapshot',
]);

export function activity({ root, trace, usage, answer, verdict }, binary, agents) {
  const partial = verdict === 'timeout' && answer === undefined;
  assert.ok(binary ? typeof root === 'string' && root.length : root === null, 'Wrong trial root');
  assert.ok(Array.isArray(trace), 'Missing trusted adapter trace');
  const started = new Set(), attempted = new Set(), reached = new Set();
  let requests = 0, failures = 0, artifact = false;
  const origin = binary ? 'propolis' : 'files';
  for (const event of trace) {
    const { agent, op, ok } = event;
    assert.ok(Number.isInteger(agent) && agent >= 1 && agent <= agents, 'Unknown agent slot');
    assert.ok(!artifact, 'Events after artifact extraction');
    if (event.location !== undefined) {
      assert.ok(started.has(agent), 'Execution before agent start');
      assert.ok(!Object.hasOwn(event, 'op') && Object.keys(event).length ===
        (event.sha256 === undefined ? 3 : 4), 'Malformed execution trace');
      if (event.location !== origin) throw new Contamination('Contaminated execution');
      if (event.root !== root) throw new Contamination('Wrong investigation');
      if (event.sha256 !== undefined) {
        assert.match(event.sha256, /^[0-9a-f]{64}$/, 'Malformed artifact digest');
        // An interrupted adapter may have logged extraction before it returned its answer.
        if (!partial) {
          assert.ok(answer != null, 'Unexpected artifact');
          const digest = createHash('sha256').update(JSON.stringify(answer)).digest('hex');
          if (event.sha256 !== digest) throw new Contamination('Artifact mismatch');
        }
        artifact = true;
      }
      continue;
    }
    if (!Object.hasOwn(event, 'op')) {
      assert.ok(Object.keys(event).length === 1 && !started.has(agent), 'Invalid agent start');
      started.add(agent);
      continue;
    }
    if (!binary) throw new Contamination('Propolis request in files trial');
    assert.ok(started.has(agent), 'Request before agent start');
    assert.ok(typeof op === 'string' && op && typeof ok === 'boolean' &&
      Object.keys(event).length === 4 && Object.hasOwn(event, 'root'), 'Malformed tool trace');
    if (event.root !== null && event.root !== root) throw new Contamination('Wrong investigation');
    requests++;
    if (!ok) failures++;
    if (!research.has(op)) continue;
    assert.equal(event.root, root, 'Missing investigation on research request');
    attempted.add(agent);
    if (ok) reached.add(agent);
  }
  if (partial) {
    assert.ok(started.size, 'No activity recorded before timeout');
    const assigned = started.size === agents && (!binary || attempted.size === agents);
    return { requests, failures, reached: reached.size, complete: false, assigned };
  }
  assert.equal(started.size, agents, 'Missing agent start');
  if (binary) {
    assert.equal(attempted.size, agents, 'Missing Propolis activity for a treatment agent');
    if (usage) assert.ok(usage.toolCalls > 0, 'Trace contradicts zero tool calls');
  }
  return { requests, failures, reached: reached.size, complete: artifact && (!binary || reached.size === agents) };
}

// Exercise the staged download without the checkout, Lean, or a running project.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';

const source = process.argv[2];
assert.ok(source, 'Pass the path to a built Propolis binary');
const temp = mkdtempSync(join(tmpdir(), 'propolis-release-'));
const exe = join(temp, basename(source));
const project = join(temp, 'Research project');
const options = {
  // A service may still be exiting when stop returns. Its working
  // directory must outlive the fixture on Windows.
  cwd: tmpdir(),
  windowsHide: true,
  encoding: 'utf8',
  timeout: 60_000,
  env: { ...process.env, PROPOLIS_NO_UI: '1', PROPOLIS_WORKSPACE_SESSION_DIR: join(temp, 'registry') },
};

function run(...args) {
  return JSON.parse(execFileSync(exe, ['--project', project, ...args], options));
}

try {
  copyFileSync(source, exe);
  const version = execFileSync(exe, ['--version'], options).trim();
  if (process.env.GITHUB_REF_NAME?.startsWith('release/')) {
    assert.equal(process.env.GITHUB_REF_NAME, version.replace(/^propolis /, 'release/v'));
  }
  const open = () => run('open', 'Why is n² + n even?');
  const request = (body) => run('request', JSON.stringify(body));
  try {
    const { root, agentArgs } = open();
    assert.ok(root, 'Opening a new investigation should return its root');
    const content = 'One of the consecutive factors n and n+1 is even.';
    const input = JSON.stringify({ op: 'write', kind: 'document', area: 'Parity', content }) + '\n';
    const { id, revision } = JSON.parse(execFileSync(exe, [...agentArgs, '--agent', 'planner'], {
      ...options, input,
    }));
    assert.ok(id);
    assert.equal(revision, 1);
    run('stop');

    const resumed = open();
    assert.equal(resumed.root, root);
    const review = request({ op: 'context', root, id, review: true });
    assert.equal(review.review, true);
    assert.equal(review.focus.content, content);
    assert.equal(review.focus.agent, undefined);
    assert.equal(review.focus.status, undefined);

    const next = content + ' Hence n(n+1) is even.';
    const edit = request({ op: 'write', root, id, revision, content: next });
    assert.equal(edit.revision, 2);
    assert.equal(request({ op: 'read', root, id, revision }).content, content);
    assert.equal(request({ op: 'read', root, id, revision: edit.revision }).content, next);
    console.log(version, 'resumed, reviewed and revised a saved investigation after restart');
  } finally {
    if (existsSync(project)) run('stop');
  }
} finally {
  rmSync(temp, { recursive: true, force: true, maxRetries: 5 });
}

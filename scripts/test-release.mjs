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
  cwd: temp,
  encoding: 'utf8',
  timeout: 60_000,
  env: { ...process.env, PROPOLIS_WORKSPACE_SESSION_DIR: join(temp, 'registry') },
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
    const input = JSON.stringify({ op: 'write', area: 'Parity', role: 'handoff', content }) + '\n';
    const { id } = JSON.parse(execFileSync(exe, [...agentArgs, '--agent', 'planner'], {
      ...options, input,
    }));
    assert.ok(id);
    run('stop');

    const resumed = open();
    assert.equal(resumed.root, root);
    assert.equal(resumed.areas[0].handoff, id);
    assert.equal(request({ op: 'read', root, id }).content, content);
    console.log(version, 'opened a fresh project and resumed its handoff after restart');
  } finally {
    if (existsSync(project)) run('stop');
  }
} finally {
  rmSync(temp, { recursive: true, force: true, maxRetries: 5 });
}

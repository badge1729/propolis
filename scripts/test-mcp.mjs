// Exercise the installed plugin command without a GUI, account or repository cwd.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { delimiter, join, resolve } from 'node:path';

const dir = 'plugins/propolis';
const read = path => JSON.parse(readFileSync(path, 'utf8'));
const config = read(dir + '/mcp.json');
const version = execFileSync(process.argv[2], ['--version'], { encoding: 'utf8' }).trim();
assert.equal(config.$schema, read(dir + '/plugin.json').$schema.replace('plugin.schema', 'mcp.schema'));
const windows = process.platform === 'win32';
const binary = windows ? 'bin/propolis.exe' : 'bin/propolis';
for (const host of ['claude', 'cursor']) {
  const manifest = read(dir + '/.' + host + '-plugin/plugin.json');
  assert.equal(manifest.version, read(dir + '/plugin.json').version);
  if (manifest.mcpServers) assert.ok(existsSync(join(dir, manifest.mcpServers)));
}
for (const folder of ['.agents/plugins', '.claude-plugin', '.cursor-plugin']) {
  const [plugin] = read(folder + '/marketplace.json').plugins;
  assert.equal(plugin.name, 'propolis');
  assert.equal(plugin.source.path ?? plugin.source, './' + dir);
}
assert.match(readFileSync(dir + '/skills/propolis/SKILL.md', 'utf8'), /propolis_run/);
const home = mkdtempSync(join(tmpdir(), 'propolis-mcp-'));
const bundle = join(home, 'Local marketplace');
const plugin = join(bundle, dir);
const exe = join(plugin, binary);
const managed = join(home, '.local', binary);
const args = ['mcp'];
const projects = ['First project', 'Second project'].map(name => join(home, name));
const personal = join(home, '.local', 'share', 'propolis', 'workspace');
const env = { ...process.env, HOME: home, USERPROFILE: home, PROPOLIS_NO_UI: '1',
  ELAN_HOME: process.env.ELAN_HOME ?? join(homedir(), '.elan'),
  PROPOLIS_WORKSPACES: projects.join(delimiter),
  PROPOLIS_WORKSPACE_SESSION_DIR: join(home, 'registry') };
env.PROPOLIS_PLUGIN_ROOT = plugin;
delete env.CLAUDE_PROJECT_DIR;
const options = { cwd: plugin, env, timeout: 60000, windowsHide: true, encoding: 'utf8' };
const revision = '2026-07-28';
const key = 'io.modelcontextprotocol/protocolVersion';
const meta = { [key]: revision, 'io.modelcontextprotocol/clientCapabilities': {} };
const rpc = (id, method, params = {}) => ({ jsonrpc: '2.0', id, method, params: { _meta: meta, ...params } });
const call = (id, name, fields, extra) => rpc(id, 'tools/call', {
  name: 'propolis_' + name, arguments: fields, _meta: { ...meta, ...extra }
});
function exchange(requests, flags = [], launch = options) {
  const input = requests.map(r => JSON.stringify(r)).join('\n') + '\n';
  const child = spawnSync(exe, [...args, ...flags], { ...launch, input });
  if (child.error) throw child.error;
  assert.equal(child.status, 0, child.stderr);
  const lines = child.stdout.trim().split(/\r?\n/).map(JSON.parse);
  const responses = lines.filter(m => 'id' in m);
  assert.equal(responses.length, requests.length);
  const replies = new Map(responses.map(m => [m.id, m]));
  assert.equal(replies.size, requests.length);
  for (const { id } of requests) {
    const msg = replies.get(id);
    assert.equal(msg.jsonrpc, '2.0');
    if (msg.result) assert.equal(msg.result.resultType, 'complete');
  }
  return { replies, lines };
}
// Exercise the actual launch declaration with no standalone executable on PATH.
function verifyLaunch({ command, args, env: vars, cwd = plugin }) {
  const input = JSON.stringify(rpc(1, 'tools/list')) + '\n';
  const response = execFileSync(command, args, { ...options, cwd, input,
    env: { ...env, PATH: '', PROPOLIS_WORKSPACES: undefined, ...vars } });
  assert.ok(JSON.parse(response).result.tools.some(t => t.name === 'propolis_open'));
}

function verifyHosts() {
  const isolated = { ...options, cwd: bundle, env: { ...env,
    CODEX_HOME: join(home, 'codex'), CLAUDE_CONFIG_DIR: join(home, 'claude'),
    PROPOLIS_PLUGIN_ROOT: undefined, PROPOLIS_WORKSPACES: undefined } };
  mkdirSync(isolated.env.CODEX_HOME);
  const codex = (...args) => execFileSync('codex', args, isolated);
  codex('plugin', 'marketplace', 'add', '.');
  codex('plugin', 'add', 'propolis@propolis');
  const server = JSON.parse(codex('mcp', 'list', '--json')).find(s => s.name === 'propolis');
  assert.ok(server?.enabled);
  assert.equal(server.transport.env.PROPOLIS_PLUGIN_ROOT, server.transport.cwd);
  assert.ok(readFileSync(server.transport.command).equals(readFileSync(exe)));
  verifyLaunch(server.transport);
  execFileSync('claude', ['plugin', 'validate', plugin], isolated);
  console.log('Codex installation and resolved MCP launch, Claude plugin validation passed');
}

try {
  const archive = resolve(process.argv[3]);
  mkdirSync(bundle);
  // Git Bash's tar treats a Windows drive letter as a remote host.
  if (windows) execFileSync(join(process.env.SystemRoot, 'System32', 'tar.exe'), ['-xf', archive, '-C', bundle]);
  else execFileSync('unzip', ['-q', archive, '-d', bundle]);
  for (const file of ['plugin.json', '.claude-plugin/plugin.json', '.cursor-plugin/plugin.json']) {
    const manifest = read(join(plugin, file));
    assert.equal(manifest.name + ' ' + manifest.version, version);
  }
  for (const [file, root, prefix] of [
    ['mcp.json', '${PLUGIN_ROOT}', './'],
    ['.mcp.json', '${CLAUDE_PLUGIN_ROOT}', '${CLAUDE_PLUGIN_ROOT}/']
  ]) {
    const server = read(join(dir, file)).mcpServers.propolis;
    assert.deepEqual(server, { type: 'stdio', command: 'propolis', args, env: { PROPOLIS_PLUGIN_ROOT: root } });
    const bundled = read(join(plugin, file)).mcpServers.propolis;
    assert.deepEqual(bundled, { ...server, command: prefix + binary });
    verifyLaunch({ ...bundled, command: bundled.command.replace(root, plugin),
      env: { PROPOLIS_PLUGIN_ROOT: bundled.env.PROPOLIS_PLUGIN_ROOT.replace(root, plugin) } });
  }
  if (process.argv.includes('--hosts')) verifyHosts();
  assert.equal(readFileSync(join(home, '.local', 'bin', '.propolis-channel'), 'utf8'), 'latest');
  assert.ok(readFileSync(managed).equals(readFileSync(exe)));
  assert.ok(readFileSync(exe).equals(readFileSync(process.argv[2])));
  assert.ok(!existsSync(join(plugin, 'launch.mjs')));
  projects.forEach(p => mkdirSync(p));
  // A self-contained plugin can negotiate even without any tools on PATH.
  const probe = overrides => spawnSync(exe, args, {
    ...options, env: { ...env, PATH: '', ...overrides }, input: JSON.stringify(rpc(1, 'tools/list')) + '\n'
  });
  // Model a host starting from its installed cache with no project or PATH.
  const automatic = { ...options, env: { ...env, PROPOLIS_WORKSPACES: undefined, PATH: '' } };
  const fresh = probe({ PROPOLIS_WORKSPACES: undefined });
  assert.equal(fresh.status, 0, fresh.stderr);
  assert.ok(!existsSync(join(personal, '.propolis')));
  const open = objective => exchange([call(1, 'open', { objective })], [], automatic)
    .replies.get(1).result.structuredContent.root;
  const first = open('Fibonacci sums');
  assert.ok(first && existsSync(join(personal, '.propolis')));
  const registry = env.PROPOLIS_WORKSPACE_SESSION_DIR;
  const marker = readdirSync(registry).find(name => name.endsWith('.propolis'));
  assert.equal(realpathSync(read(join(registry, marker)).executable), realpathSync(managed));
  // Holding the running release requires no download or service restart.
  const pin = version.split(' ')[1];
  const held = JSON.parse(execFileSync(managed, ['update', '--version', pin], automatic));
  assert.equal(held.status, 'current');
  assert.equal(readFileSync(join(home, '.local', 'bin', '.propolis-channel'), 'utf8'), 'pinned');
  const second = open('Prime gaps');
  assert.ok(second && second !== first);
  execFileSync(exe, ['stop', '--project', personal], options);
  assert.equal(open('Fibonacci sums'), first);
  const list = JSON.parse(execFileSync(managed, ['list', '--project', personal], options));
  assert.deepEqual(new Set(list.investigations.map(row => row.id)), new Set([first, second]));
  assert.ok(!existsSync(join(home, '.propolis')));
  const forbidden = probe({ PROPOLIS_WORKSPACES: plugin });
  assert.notEqual(forbidden.status, 0);
  assert.match(forbidden.stderr, /outside the plugin directory/);
  const missing = probe({ PROPOLIS_WORKSPACES: join(home, 'missing') });
  assert.notEqual(missing.status, 0);
  // The project named by the host overrides the personal workspace, even
  // when the server's working directory is the same plugin cache.
  const host = { ...automatic, env: { ...automatic.env, CLAUDE_PROJECT_DIR: projects[0] } };
  const selected = exchange([rpc(1, 'server/discover')], [], host).replies.get(1).result;
  assert.ok(selected.instructions.includes('First project'));
  const fallback = exchange([rpc(1, 'server/discover')], [], automatic).replies.get(1).result;
  assert.ok(fallback.instructions.includes('workspace'));
  assert.notEqual(selected.instructions, fallback.instructions);
  assert.ok(!existsSync(join(plugin, '.propolis')));
  console.log('Automatic workspace, cross-process resume and explicit project guards passed');
  const { replies } = exchange([
    rpc(1, 'server/discover'), rpc(2, 'tools/list'),
    rpc(3, 'server/discover', { _meta: { ...meta, [key]: 'unknown' } }),
    rpc(4, 'tools/list', { _meta: { [key]: revision } }),
    call(5, 'open', { objective: 'Ambiguous' }),
    call(6, 'open', { workspace: home, objective: 'Unauthorized' }),
  ]);
  assert.deepEqual(replies.get(1).result.supportedVersions, [revision]);
  assert.equal(replies.get(3).error.code, -32022);
  for (const id of [4, 5, 6]) assert.equal(replies.get(id).error.code, -32602);
  const tools = replies.get(2).result.tools;
  const readTools = tools.filter(t => t.annotations.readOnlyHint).map(t => t.name).sort();
  assert.deepEqual(readTools, ['propolis_context', 'propolis_read', 'propolis_search']);
  const experiment = tools.find(t => t.name === 'propolis_experiment');
  assert.ok(experiment.inputSchema.properties.python);
  assert.equal(experiment.inputSchema.additionalProperties, false);
  assert.ok(!tools.find(t => t.name === 'propolis_run').inputSchema.properties.python);
  const [a, b] = tools[0].inputSchema.properties.workspace.enum;
  assert.ok(a && b && a !== b);
  for (const t of tools) assert.ok(t.inputSchema.required.includes('workspace'));
  assert.ok(projects.every(p => !existsSync(join(p, '.propolis'))));
  const opened = exchange([call(1, 'open', { workspace: a, objective: 'One' }, { progressToken: 'p' }),
    call(2, 'open', { workspace: b, objective: 'Two' })]);
  const progress = opened.lines.filter(m => m.method === 'notifications/progress');
  assert.deepEqual(progress.map(m => [m.params.progressToken, m.params.progress]), [['p', 0], ['p', 1]]);
  assert.ok(opened.lines.indexOf(progress[1]) < opened.lines.indexOf(opened.replies.get(1)));
  const root = opened.replies.get(1).result.structuredContent.root;
  assert.ok(root && root !== opened.replies.get(2).result.structuredContent.root);
  const saved = exchange([call(1, 'write', { workspace: a, root, content: 'An isolated observation' })]);
  const { id } = saved.replies.get(1).result.structuredContent;
  assert.ok(id);
  const reads = exchange([
    call(1, 'read', { workspace: a, root, id }),
    call(2, 'read', { workspace: b, root, id }),
    call(3, 'read', { workspace: a, op: 'write', content: 'Wrong operation' }),
    call(4, 'run', { workspace: a, op: 'list' }),
    call(5, 'context', { workspace: a, root }),
    call(6, 'search', { workspace: a, root, query: 'isolated' }),
    call(7, 'write', { workspace: a, objective: 'Must use open' }),
    call(8, 'experiment', { workspace: a, root, op: 'write' }),
  ]).replies;
  assert.equal(reads.get(1).result.structuredContent.content, 'An isolated observation');
  assert.equal(reads.get(2).result.isError, true);
  assert.equal(reads.get(3).error.code, -32602);
  assert.equal(reads.get(4).result.structuredContent.investigations.length, 1);
  assert.equal(reads.get(5).result.structuredContent.root, root);
  assert.equal(reads.get(6).result.isError, false);
  assert.equal(reads.get(7).error.code, -32602);
  assert.equal(reads.get(8).error.code, -32602);
  // A new CLI connection and a fresh plugin process must reopen the same root.
  const resumed = exchange([call(1, 'open', { workspace: a, objective: 'One' })]);
  assert.equal(resumed.replies.get(1).result.structuredContent.root, root);
  const pinned = exchange([call(1, 'open', { workspace: b, objective: 'Denied' })],
    ['--memory', '--project', home]);
  assert.equal(pinned.replies.get(1).error.code, -32602);
  const fixed = exchange([rpc(1, 'tools/list'), call(2, 'run', { op: 'list' })], ['--project', projects[0]]);
  assert.ok(fixed.replies.get(1).result.tools.every(t => !t.inputSchema.properties.workspace));
  assert.equal(fixed.replies.get(2).result.structuredContent.investigations.length, 1);
  const overview = JSON.parse(execFileSync(exe, ['schema'], options));
  const single = fixed.replies.get(1).result.tools;
  const keys = single.flatMap(t => Object.keys(t.inputSchema.properties));
  assert.deepEqual(new Set(Object.keys(overview.properties)), new Set([...keys, 'for']));
  assert.ok(!keys.includes('pageGuard'));
  assert.ok(reads.get(6).result.structuredContent.hits[0].readRequest.workspace === a);

  // Both clients work against the same durable record, including a stale edit.
  const project = fixed.replies.get(2).result.structuredContent.investigations[0].id === root
    ? projects[0] : projects[1];
  const cli = (requests, dir = project, launch = options) => execFileSync(exe, ['agent', '--project', dir], {
    ...launch, input: requests.map(q => JSON.stringify(q)).join('\n') + '\n'
  }).trim().split(/\r?\n/).map(JSON.parse);
  const edit = { op: 'write', root, id, revision: 1, content: 'Revised from CLI' };
  const [catalog, edited] = cli([{ op: 'schema' }, edit]);
  assert.equal(edited.revision, 2);
  const named = op => op === 'run' ? 'experiment' : op;
  assert.deepEqual(tools.map(t => t.name).sort(),
    ['run', ...catalog.operations.map(named)].map(n => 'propolis_' + n).sort());
  const schemas = cli(catalog.operations.map(op => ({ op: 'schema', for: op })));
  for (const [i, op] of catalog.operations.entries()) {
    const full = schemas[i];
    const compact = single.find(t => t.name === 'propolis_' + named(op)).inputSchema;
    assert.deepEqual(compact.required, full.required);
    for (const [field, spec] of Object.entries(compact.properties)) {
      assert.deepEqual(spec, full.properties[field], op + '.' + field);
      for (const dep of full.dependentRequired?.[field] ?? []) {
        assert.ok(dep in compact.properties, op + '.' + field + ' requires ' + dep);
      }
    }
  }
  const finalize = single.find(t => t.name === 'propolis_finalize').inputSchema;
  assert.ok(!('format' in finalize.properties) && 'paper' in finalize.properties);
  assert.ok(schemas[catalog.operations.indexOf('finalize')].properties.metadata);
  const cases = [
    { op: 'read', root, id }, { op: 'read', root, id, revision: 1 },
    edit, { op: 'read', root, id, revision: 0 }, { op: 'run', root, id },
    { op: 'read', root, id: '@999' }
  ];
  const expected = cli(cases);
  assert.equal(expected[2].code, 'revision_conflict');
  assert.deepEqual(expected[2].next, { op: 'read', root, id, revision: 2 });
  execFileSync(exe, ['stop', '--project', project], options);
  assert.equal(expected[0].content, edit.content);
  assert.equal(expected[1].content, 'An isolated observation');
  const actual = exchange(cases.map(({ op, ...fields }, i) =>
    call(i, named(op), { workspace: a, ...fields }))).replies;
  for (const [i, answer] of expected.entries()) {
    const result = actual.get(i).result;
    assert.equal(result.isError, i >= 2);
    if (answer.next) answer.next.workspace = a;
    assert.deepEqual(result.structuredContent, answer);
    assert.deepEqual(JSON.parse(result.content[0].text), answer);
  }
  const recovery = exchange([2, 3, 4, 5].map(i =>
    call(i, 'run', actual.get(i).result.structuredContent.next))).replies;
  const recovered = i => recovery.get(i).result.structuredContent;
  assert.equal(recovered(2).content, edit.content);
  assert.equal(recovered(3).properties.op.const, 'read');
  assert.equal(recovered(4).properties.op.const, 'run');
  assert.equal(recovered(5).hits[0].id, id);
  // Both the first page and its continuations must fit after workspace routing.
  const text = 'a"\n∀'.repeat(450);
  const [long] = cli(Array.from({ length: 6 }, (_, i) =>
    ({ op: 'write', root, title: 'Observation ' + i, content: text })));
  const budgets = [1024, 2048];
  const pages = exchange(budgets.flatMap(budget => [
    call(budget, 'context', { workspace: a, root, budget }),
    call(budget + 1, 'read', { workspace: a, root, id: long.id, budget }),
  ])).replies;
  for (const [n, message] of pages) {
    const reply = message.result.structuredContent;
    const budget = n - n % 2;
    assert.equal(reply.root, root);
    assert.ok([...JSON.stringify(reply)].length <= budget);
    assert.equal((reply.pageRequest ?? reply.readRequest).workspace, a);
  }
  const firstPage = pages.get(1025).result.structuredContent;
  let content = firstPage.content ?? '';
  let next = firstPage.pageRequest;
  while (next) {
    assert.equal(next.workspace, a);
    const page = exchange([call(1, 'run', next)]).replies.get(1).result.structuredContent;
    assert.ok([...JSON.stringify(page)].length <= 1024);
    assert.ok(page.text.length && content.length < text.length);
    content += page.text;
    next = page.pageRequest;
  }
  assert.equal(content, text);
  console.log('Plugin metadata, discovery, progress, isolation and CLI/MCP parity passed');
  if (process.argv.includes('--bench')) {
    // Benchmark projects and service registries are explicit. Keep the real
    // toolchain profile so Lean and Tectonic can resolve their caches.
    const launch = { ...options, env: { ...env, HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE } };
    console.log('Discovery bytes', { cli: bytes(overview), mcp: bytes(single) });
    for (const mode of ['cli', 'mcp']) {
      const dir = join(home, mode);
      mkdirSync(dir);
      projects.push(dir);
      benchmark(mode, request => {
        if (mode === 'cli') return cli([request], dir, launch)[0];
        const { op, ...fields } = request;
        const tool = catalog.operations.includes(op) ? call(1, named(op), fields) : call(1, 'run', request);
        const reply = exchange([tool], ['--project', dir], launch).replies.get(1);
        assert.ok(reply.result, JSON.stringify(reply.error));
        return reply.result.structuredContent;
      });
    }
  }
  if (process.argv.includes('--lean')) {
    // Restart with the system toolchain on PATH, still without a project override.
    execFileSync(exe, ['stop', '--project', personal], options);
    const launch = { ...options, env: { ...env, PROPOLIS_WORKSPACES: undefined } };
    // Each call launches a fresh plugin process, including publication polls.
    const send = (tool, fields) => {
      const { result, error } = exchange([call(1, tool, fields)], [], launch).replies.get(1);
      assert.ok(!error && !result.isError, JSON.stringify(error ?? result.structuredContent));
      return result.structuredContent;
    };
    const trial = send('experiment', { root: first, python: 'print(6 * 7)', scratch: true });
    assert.equal(trial.result.output.trim(), '42');
    const goal = send('open', { objective: 'Identity', formal: '∀ p : Prop, p → p' }).root;
    const proof = send('write', { root: goal, proves: goal, name: 'identityProof', lean: 'intro p h; exact h' });
    let done = send('finalize', { root: goal, id: proof.id, revision: proof.revision, waitMs: 0 });
    assert.equal(done.status, 'pending');
    const ticket = done.next;
    assert.equal(ticket.op, 'job');
    const [denied] = cli([{ ...ticket, root: second }], personal);
    assert.equal(denied.status, 'error');
    for (let i = 0; i < 12 && done.next; i++) done = send('run', done.next);
    assert.equal(done.status, 'finalized');
    assert.equal(done.verification.target, goal);
    assert.equal(done.verification.freshReplay, true);
    assert.match(readFileSync(done.file, 'utf8'), /identityProof/);
    assert.deepEqual(cli([ticket], personal)[0], done);
    console.log('Plugin experiment, Lean certification and resumable publication passed');
  }
} finally {
  for (const project of [...projects, personal]) {
    if (existsSync(join(project, '.propolis'))) spawnSync(exe, ['--project', project, 'stop'], options);
  }
  rmSync(home, { recursive: true, force: true, maxRetries: 5 });
}

function bytes(value) {
  return Buffer.byteLength(JSON.stringify(value));
}

// Identical requests on fresh projects. Measure the logical payload once,
// independent of JSON-RPC framing and the MCP text fallback.
function benchmark(mode, send) {
  const stats = { mode, calls: 0, replyBytes: 0, recoveryCalls: 0, elapsedMs: 0 };
  function ask(request, conflict = false) {
    const start = performance.now();
    const reply = send(request);
    stats.elapsedMs += Math.round(performance.now() - start);
    stats.calls++;
    stats.replyBytes += bytes(reply);
    assert.equal(reply.status === 'error', conflict, JSON.stringify(reply));
    return reply;
  }
  const opening = ask({ op: 'open', objective: 'Identity', formal: '∀ p : Prop, p → p' });
  const { root } = opening;
  stats.openBytes = bytes(opening);
  assert.equal(ask({ op: 'context', root }).root, root);
  const write = fields => ask({ op: 'write', root, ...fields });
  const note = write({ agent: 'A', content: 'Assume p.' });
  const edit = { op: 'write', root, id: note.id, revision: note.revision };
  ask({ ...edit, agent: 'B', content: 'Use the hypothesis.' });
  const stale = ask({ ...edit, agent: 'A', title: 'Proof' }, true);
  assert.equal(stale.code, 'revision_conflict');
  const before = stats.calls;
  const current = ask(stale.next);
  assert.equal(current.content, 'Use the hypothesis.');
  const paper = write({ id: current.id, revision: current.revision, agent: 'A',
    title: 'Identity', content: '## Proof\n\nLet $p$ be a proposition. Given a proof of $p$, return that same proof.' });
  stats.recoveryCalls = stats.calls - before;
  const statement = write({ formal: '∀ p : Prop, p → p' });
  const helper = write({ name: 'passThrough', proves: statement.id, lean: 'intro p h; exact h', check: true });
  function complete(reply) {
    while (reply.next?.op === 'job') {
      assert.equal(reply.status, 'pending');
      assert.ok(['queued', 'starting', 'running'].includes(reply.job.status));
      assert.ok(stats.calls < 40, 'Job failed to finish within the benchmark call budget');
      reply = ask(reply.next);
    }
    return reply;
  }
  const verified = complete(helper);
  const hit = ask({ op: 'search', root, kind: 'proof', query: 'passThrough' }).hits[0];
  assert.equal(hit.pin?.id, helper.id, JSON.stringify(verified));
  const proof = write({ name: 'identityProof', proves: root, uses: [hit.pin], lean: 'exact passThrough' });
  write({ id: helper.id, revision: helper.revision, lean: 'intro p; exact fun h => h' });
  complete(ask({ op: 'check', root, id: proof.id, revision: proof.revision }));
  const finish = ask({ op: 'context', root }).finishRequest;
  assert.equal(finish.id, proof.id);
  const done = complete(ask({ ...finish, waitMs: 0, ...(process.argv.includes('--paper') && { paper: paper.id }) }));
  assert.equal(done.status, 'finalized', JSON.stringify(done));
  assert.equal(done.verification.freshReplay, true);
  assert.ok(existsSync(done.file) && existsSync(done.receipt));
  assert.match(readFileSync(done.file, 'utf8'), /exact fun h => h/);
  if (process.argv.includes('--paper')) assert.ok(existsSync(done.pdf));
  console.log(JSON.stringify(stats));
}

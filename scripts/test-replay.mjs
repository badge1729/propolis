// Measure full independent replay, including fresh Lean startup and kernel checks.
import assert from 'node:assert/strict'
import {execFileSync, spawnSync} from 'node:child_process'
import {mkdtempSync, rmSync} from 'node:fs'
import {tmpdir} from 'node:os'
import {join, resolve} from 'node:path'

const exe = resolve(process.argv[2])
const count = Number(process.argv[3] || 10)
const cwd = mkdtempSync(join(tmpdir(), 'propolis-replay-'))
const project = join(cwd, 'project')
const options = {cwd, windowsHide:true, encoding:'utf8', maxBuffer:32<<20,
  env:{...process.env, PROPOLIS_NO_UI:'1', PROPOLIS_WORKSPACE_SESSION_DIR:join(cwd,'registry')}}
const run = (...args) => JSON.parse(execFileSync(exe, args, options))
try {
  const {root} = run('open', 'Chain', '--project', project)
  try {
    const requests = [{op:'write', id:root, revision:1, formal:'True'}]
    for (let i = 0; i < count; ++i) {
      requests.push({op:'write', formal:'True'})
      requests.push({op:'write', name:'step'+i, proves:'@'+(2*i+1),
        uses:i ? ['@'+(2*i)] : [], lean:i ? 'exact step'+(i-1) : 'trivial'})
    }
    requests.push({op:'write', name:'answer', proves:{id:root, root, revision:2},
      uses:['@'+(2*count)], lean:'exact step'+(count-1)})
    const lines = execFileSync(exe, ['agent','--project',project,'--root',root], {
      ...options, input:requests.map(q=>JSON.stringify(q)).join('\n')+'\n'
    })
    for (const row of lines.trim().split(/\r?\n/).map(JSON.parse)) assert(!row.error, row.error)
  } finally { run('stop','--project',project) }
  const start = performance.now()
  const report = run('verify',project,'--trust')
  assert.equal(report.replay,'passed')
  assert.equal(report.proofs.length,count+1)
  assert(report.proofs.every(p=>p.passed))
  assert(report.proofs.find(p=>p.originalObjective).objectiveHash)
  console.log(JSON.stringify({helpers:count, freshRuns:report.freshRuns ?? count+1,
    elapsedMs:Math.round(performance.now()-start)}))
  if (process.argv.includes('--assert-batch')) {
    assert.equal(report.freshRuns, 2)
    assert.deepEqual(report.objectives[0].resolution.proofs, [report.objectives[0].resolution.proof])

    // The exact same project without a compiler must stop after one attempt.
    // Keep the missing toolchain local to this child, even on Windows.
    const env = {...options.env}
    for (const key of Object.keys(env)) {
      if (['PATH', 'ELAN_HOME'].includes(key.toUpperCase())) delete env[key]
    }
    const unavailable = spawnSync(exe, ['verify', project, '--trust'], {
      ...options, env: {...env, PATH:cwd, ELAN_HOME:join(cwd, 'no-elan')}
    })
    assert.equal(unavailable.status, 1, unavailable.stderr)
    const failed = JSON.parse(unavailable.stdout)
    assert.equal(failed.replay, 'failed')
    assert.match(failed.aborted, /Lean is missing/)
    assert.equal(failed.freshRuns, 1)
    assert.deepEqual(failed.proofs, [])
    assert.equal(failed.objectives[0].resolution, 'unverified')
  }
} finally { rmSync(cwd,{recursive:true,force:true,maxRetries:5}) }

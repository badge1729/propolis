// node scripts/test-scale.mjs PATH_TO_PROPOLIS [helpers] [iterations] [--lean] [--persistent] [--wide]
import assert from 'node:assert/strict'
import {execFileSync, spawn} from 'node:child_process'
import {once} from 'node:events'
import {mkdtempSync, readFileSync, rmSync, readdirSync} from 'node:fs'
import {tmpdir} from 'node:os'
import {join, resolve} from 'node:path'
import {createInterface} from 'node:readline'

const helpers = Number(process.argv[3] || 100)
const iterations = Number(process.argv[4] || 4)
assert(helpers > 0 && iterations > 0)
const dir = mkdtempSync(join(tmpdir(), 'propolis-scale-'))
const persistent = process.argv.includes('--persistent')
const wide = process.argv.includes('--wide')
const exe = resolve(process.argv[2])
const registry = join(dir,'.registry')
const opts = {cwd:dir, windowsHide:true, env:{...process.env, PROPOLIS_NO_UI:'1', PROPOLIS_WORKSPACE_SESSION_DIR:registry}}
const service = persistent && spawn(exe, ['serve'], {...opts,stdio:'inherit'})
const stopped = service && once(service,'exit')
if (service) {
  for (let i=0; ; i++) {
    try { if (readdirSync(registry,{recursive:true}).some(s=>s.endsWith('.propolis'))) break }
    catch (e) { if (e.code!=='ENOENT') throw e }
    if (service.exitCode!==null || i>300) {service.kill();throw Error('Service startup failed')}
    await new Promise(r=>setTimeout(r, 50))
  }
}
const child = spawn(exe, persistent ? ['agent'] : ['agent','--memory'], {...opts, stdio:['pipe','pipe','inherit']})
const exit = once(child, 'exit')
const replies = createInterface({input:child.stdout})[Symbol.asyncIterator]()
const latencyMs = {}

function peakMemory(pid) {
  if (process.platform === 'win32') {
    const bytes = execFileSync('powershell.exe', [
      '-NoProfile', '-Command', '(Get-Process -Id ' + pid + ').PeakWorkingSet64'
    ], {windowsHide:true})
    return Math.round(Number(bytes) / 1048576)
  }
  if (process.platform === 'linux') {
    const status = readFileSync('/proc/' + pid + '/status', 'utf8')
    return Math.round(Number(status.match(/VmHWM:\s+(\d+)/)?.[1]) / 1024)
  }
  return null
}

async function call(request, metric = request.op) {
  const start = performance.now()
  child.stdin.write(JSON.stringify(request) + '\n')
  const reply = JSON.parse((await replies.next()).value)
  const samples = latencyMs[metric] ??= []
  samples.push(Math.round((performance.now() - start) * 10) / 10)
  assert(!reply.error, JSON.stringify(reply).slice(0, 500))
  return reply
}

try {
  const {root} = await call({op:'open', objective:'Scale test', formal:'True'})
  const goal = await call({op:'write', formal:'True'})
  let first, last, snapshotBytes
  for (let i = 0; i < helpers; i++) {
    const step = await call({
      op:'write', name:'step' + i, proves:goal.id,
      lean:i ? 'exact step' + (wide ? 0 : i - 1) : 'trivial', uses:last ? [wide ? first : last] : [],
      agent:'worker'+(i%3)
    })
    first ??= step.id
    last = step.id
  }
  const lean = 'exact step' + (helpers - 1)
  let proof = await call({op:'write', name:'result', proves:root, lean, uses:[last]})
  const follow = frame => ({op:'snapshot', compact:true, since:frame.events.at(-1).seq, pageGuard:frame.pageGuard})
  for (let i = 0; i < iterations; i++) {
    const snapshot = await call({op:'snapshot',compact:true})
    assert.equal(snapshot.records.length, helpers+3)
    snapshotBytes = Buffer.byteLength(JSON.stringify(snapshot))
    assert.equal((await call(follow(snapshot), 'idle')).unchanged, true)
    await call({}, 'context')
    await call({op:'search', query:'step'})
    if (process.argv.includes('--lean')) {
      const result = await call({
        op:'check', id:proof.id, revision:proof.revision, waitMs:600000, timeoutMs:450000
      })
      assert.equal(result.check?.status ?? result.status, 'checked', JSON.stringify(result).slice(0, 800))
    }
    if (i + 1 < iterations) {
      proof = await call({op:'write', id:proof.id, revision:proof.revision, lean:lean + ' -- ' + i})
    }
  }
  const before = await call({op:'snapshot',compact:true})
  const note = await call({op:'write',content:'Preliminary observation'})
  const added = await call(follow(before), 'newDocument')
  assert.equal(added.document.id, note.id)
  await call({op:'write',id:note.id,revision:1,content:'Revised observation'})
  const edited = await call(follow(added), 'editDocument')
  assert.equal(edited.document.revision, 2)
  assert.equal((await call(follow(before), 'missedEvents')).records.length, helpers+4)
  await call({op:'write', id:first, revision:1, lean:'exact True.intro'}, 'invalidate')
  assert.equal((await call({op:'read', id:proof.id})).status, 'stale')
  const refreshed = await call(follow(edited), 'dependencies')
  assert.equal(refreshed.records.find(r=>r.id===proof.id).stale, true)
  const {write, ...samples} = latencyMs
  const writeMs = write.reduce((a,b) => a + b, 0)
  function percentiles(values) {
    const sorted = [...values].sort((a,b)=>a-b)
    return [0.5,0.95].map(q=>sorted[Math.ceil(q*sorted.length)-1])
  }
  console.log(JSON.stringify({
    persistent,wide,snapshotBytes,editBytes:Buffer.byteLength(JSON.stringify(edited)),snapshotP50P95:percentiles(samples.snapshot),writeP50P95:percentiles(write),
    peakServiceMiB:service ? peakMemory(service.pid) : null,
    helpers, peakAgentMiB:peakMemory(child.pid), writeMs:Math.round(writeMs),
    writesPerSecond:Math.round(1000 * write.length / writeMs), latencyMs:samples
  }))
} finally {
  child.stdin.end()
  await exit
  if(service && service.exitCode===null) {
    try { execFileSync(exe,['stop'],opts) } finally { if(service.exitCode===null) await stopped }
  }
  rmSync(dir, {recursive:true, force:true,maxRetries:5})
}

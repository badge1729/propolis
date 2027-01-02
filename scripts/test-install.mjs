// Run with the host's release binary. Only the HTTP calls are replaced.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const windows = process.platform === 'win32';
const platform = { win32: 'windows', linux: 'linux', darwin: 'macos' }[process.platform];
const arch = { x64: 'x86_64', arm64: 'aarch64' }[process.arch];
const exe = windows ? 'propolis.exe' : 'propolis';
const asset = `propolis-${platform}-${arch}${windows ? '.exe' : ''}`;
const source = readFileSync(process.argv[2]);
const releaseVersion = execFileSync(process.argv[2], ['--version'], { encoding: 'utf8' }).trim().split(' ')[1];
assert.match(releaseVersion, /^\d+\.\d+\.\d+$/);
const hash = data => createHash('sha256').update(data).digest('hex');
const release = 'https://github.com/badge1729/propolis/releases';
const directory = realpathSync(mkdtempSync(join(tmpdir(), 'propolis-test-')));
const home = join(directory, 'test home');
const bin = windows ? join(directory, 'install dir') : join(home, '.local', 'bin');
const binary = join(bin, exe);
const manifest = join(directory, 'SHA256SUMS');
const payload = join(directory, asset);
const installer = resolve('scripts', windows ? 'install.ps1' : 'install.sh');
const env = {
  ...process.env, PROPOLIS_NO_UI: '1', PROPOLIS_VERSION: 'latest',
  ...(!windows && { HOME: home, PATH: directory + ':' + process.env.PATH }),
};
delete env.PROPOLIS_TEST_RACE;
if (windows) env.PROPOLIS_INSTALL_DIR = bin;
else delete env.PROPOLIS_INSTALL_DIR; // Exercise the Unix default inside the fixture.

function run(program, args) {
  const result = spawnSync(program, args, {
    cwd: directory, env, encoding: 'utf8', windowsHide: true, timeout: 60_000, killSignal: 'SIGKILL',
  });
  // Only a normal exit can establish that the installer rejected bad input.
  assert.ifError(result.error);
  assert.equal(result.signal, null);
  assert.ok(Number.isInteger(result.status));
  return result;
}

function install(version) {
  const args = windows ? [
    '-NoProfile', '-NonInteractive', '-Command', `
      $ErrorActionPreference = 'Stop'
      function Invoke-WebRequest([switch] $UseBasicParsing, $Method, $Uri, $OutFile, $TimeoutSec) {
          if (!$TimeoutSec) { throw 'Expected a download timeout' }
          if ($Method -eq 'Head' -and $Uri -eq '${release}/latest') {
              return @{BaseResponse=@{ResponseUri=[uri]'${release}/tag/v${releaseVersion}'}}
          }
          if ($Uri -notlike '${release}/download/v${releaseVersion}/*') { throw "Unexpected URL $Uri" }
          [IO.File]::Copy((Join-Path $PWD (Split-Path -Leaf $Uri)), $OutFile, $true)
          if ($Uri -like '*/${asset}') {
              $target = Join-Path $env:PROPOLIS_INSTALL_DIR '${exe}'
              if ($env:PROPOLIS_TEST_RACE -eq 'file') { [IO.File]::WriteAllText($target, 'concurrent') }
              if ($env:PROPOLIS_TEST_RACE -eq 'directory') { [void] [IO.Directory]::CreateDirectory($target) }
          }
      }
      & { ${readFileSync(installer, 'utf8')} } ${version ? '-Version ' + version : ''}
    `,
  ] : [installer, ...(version ? ['--version', version] : [])];
  return run(windows ? 'powershell.exe' : 'sh', args);
}

function checkInstall(version) {
  const result = install(version);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout.trim(), binary);
  assert.equal(hash(readFileSync(binary)), hash(source));
}

try {
  if (!windows) writeFileSync(join(directory, 'curl'), `#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) shift; output=$1 ;;
        ${release}/latest) echo ${release}/tag/v${releaseVersion}; exit ;;
        ${release}/download/v${releaseVersion}/*)
            cp "\${1##*/}" "$output"
            if [ "$1" = "${release}/download/v${releaseVersion}/${asset}" ]; then
                case "\${PROPOLIS_TEST_RACE:-}" in
                    file) printf concurrent > "$PROPOLIS_INSTALL_DIR/${exe}" ;;
                    directory) mkdir "$PROPOLIS_INSTALL_DIR/${exe}" ;;
                esac
            fi
            exit ;;
    esac
    shift
done
exit 1
`, { mode: 0o755 });
  // Checking whether an upgrade exists must work without fetching any assets.
  env.PROPOLIS_RESOLVE_ONLY = '1';
  const latest = install();
  assert.equal(latest.status, 0, latest.stderr);
  assert.equal(latest.stdout.trim(), releaseVersion);
  env.PROPOLIS_RESOLVE_ONLY = '0';
  const entry = hash('other') + '  ' + asset + '.zip\n' + hash(source) + '  ' + asset + '\n';
  writeFileSync(payload, source);
  writeFileSync(manifest, entry);
  checkInstall('v' + releaseVersion);
  assert.equal(readFileSync(join(bin, '.propolis-channel'), 'utf8'), 'pinned');
  assert.equal(run(binary, ['--version']).status, 0);
  env.PROPOLIS_INSTALL_DIR = bin;
  writeFileSync(payload, 'corrupt download');
  checkInstall(releaseVersion); // The matching installation must skip the binary download.
  const fresh = join(directory, 'fresh');
  env.PROPOLIS_INSTALL_DIR = fresh;
  const corrupt = install();
  assert.notEqual(corrupt.status, 0);
  assert.match(corrupt.stderr, /SHA-256\s+mismatch/);
  assert.deepEqual(readdirSync(fresh), []);
  writeFileSync(payload, source);
  writeFileSync(manifest, entry + entry);
  const duplicate = install();
  assert.notEqual(duplicate.status, 0);
  assert.match(duplicate.stderr, /Expected\s+one\s+SHA256SUMS\s+entry/);
  assert.deepEqual(readdirSync(fresh), []);
  writeFileSync(manifest, entry);
  env.PROPOLIS_TEST_RACE = 'file';
  assert.notEqual(install().status, 0);
  assert.equal(readFileSync(join(fresh, exe), 'utf8'), 'concurrent');
  const race = join(directory, 'directory race');
  env.PROPOLIS_INSTALL_DIR = race;
  env.PROPOLIS_TEST_RACE = 'directory';
  assert.notEqual(install().status, 0);
  assert.deepEqual(readdirSync(race), [exe]);
  assert.deepEqual(readdirSync(join(race, exe)), []);
  delete env.PROPOLIS_TEST_RACE;
  env.PROPOLIS_INSTALL_DIR = bin;
  writeFileSync(binary, 'prior version');
  const existing = install();
  assert.notEqual(existing.status, 0);
  assert.match(existing.stderr, /propolis update/);
  assert.equal(readFileSync(binary, 'utf8'), 'prior version');
  assert.equal(readFileSync(join(bin, '.propolis-channel'), 'utf8'), 'pinned');
  env.PROPOLIS_INSTALL_DIR = join(directory, 'automatic');
  const policy = join(env.PROPOLIS_INSTALL_DIR, '.propolis-channel');
  assert.equal(install().status, 0);
  assert.equal(readFileSync(policy, 'utf8'), 'latest');
  assert.equal(install('v' + releaseVersion).status, 0);
  assert.equal(readFileSync(policy, 'utf8'), 'pinned');
  rmSync(policy);
  assert.equal(install().status, 0);
  assert.equal(readFileSync(policy, 'utf8'), 'latest');
  rmSync(join(env.PROPOLIS_INSTALL_DIR, exe));
  writeFileSync(policy, '0.5.1');
  assert.equal(install().status, 0);
  assert.equal(readFileSync(policy, 'utf8'), 'latest');
  console.log('Verified install, reuse, pin changes, policy repair, integrity and concurrent installation.');
} finally {
  rmSync(directory, { recursive: true, force: true });
}

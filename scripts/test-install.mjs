// Run with the host's release binary. Only the HTTP calls are replaced.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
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
const hash = data => createHash('sha256').update(data).digest('hex');
const release = 'https://github.com/badge1729/propolis/releases';
const directory = realpathSync(mkdtempSync(join(tmpdir(), 'propolis-test-')));
const bin = join(directory, 'install dir');
const binary = join(bin, exe);
const manifest = join(directory, 'SHA256SUMS');
const payload = join(directory, asset);
const installer = resolve('scripts', windows ? 'install.ps1' : 'install.sh');
const env = {
  ...process.env, PROPOLIS_INSTALL_DIR: bin, PROPOLIS_VERSION: 'latest',
  ...(!windows && { PATH: directory + ':' + process.env.PATH }),
};

function install(version) {
  const args = windows ? [
    '-NoProfile', '-NonInteractive', '-Command', `
      $ErrorActionPreference = 'Stop'
      function Invoke-WebRequest([switch] $UseBasicParsing, $Method, $Uri, $OutFile, $TimeoutSec) {
          if (!$TimeoutSec) { throw 'Expected a download timeout' }
          if ($Method -eq 'Head' -and $Uri -eq '${release}/latest') {
              return @{BaseResponse=@{ResponseUri=[uri]'${release}/tag/v1.2.3'}}
          }
          if ($Uri -notlike '${release}/download/v1.2.3/*') { throw "Unexpected URL $Uri" }
          [IO.File]::Copy((Join-Path $PWD (Split-Path -Leaf $Uri)), $OutFile, $true)
          if ($env:PROPOLIS_TEST_RACE -eq '1' -and $Uri -like '*/${asset}') {
              [IO.File]::WriteAllText((Join-Path $env:PROPOLIS_INSTALL_DIR '${exe}'), 'concurrent')
          }
      }
      & { ${readFileSync(installer, 'utf8')} } ${version ? '-Version ' + version : ''}
    `,
  ] : [installer, ...(version ? ['--version', version] : [])];
  return spawnSync(windows ? 'powershell.exe' : 'sh', args, {
    cwd: directory, env, encoding: 'utf8',
  });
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
        ${release}/latest) echo ${release}/tag/v1.2.3; exit ;;
        ${release}/download/v1.2.3/*)
            cp "\${1##*/}" "$output"
            if [ "$1" = "${release}/download/v1.2.3/${asset}" ] && [ "\${PROPOLIS_TEST_RACE:-}" = 1 ]; then
                printf concurrent > "$PROPOLIS_INSTALL_DIR/${exe}"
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
  assert.equal(latest.stdout.trim(), '1.2.3');
  env.PROPOLIS_RESOLVE_ONLY = '0';
  const entry = hash('other') + '  ' + asset + '.zip\n' + hash(source) + '  ' + asset + '\n';
  writeFileSync(payload, source);
  writeFileSync(manifest, entry);
  checkInstall('v1.2.3');
  assert.equal(spawnSync(binary, ['--version']).status, 0);
  writeFileSync(payload, 'corrupt download');
  checkInstall('1.2.3'); // The matching installation must skip the binary download.
  const fresh = join(directory, 'fresh');
  env.PROPOLIS_INSTALL_DIR = fresh;
  assert.notEqual(install().status, 0);
  assert.deepEqual(readdirSync(fresh), []);
  writeFileSync(payload, source);
  writeFileSync(manifest, entry + entry);
  assert.notEqual(install().status, 0);
  assert.deepEqual(readdirSync(fresh), []);
  writeFileSync(manifest, entry);
  env.PROPOLIS_TEST_RACE = '1';
  assert.notEqual(install().status, 0);
  assert.equal(readFileSync(join(fresh, exe), 'utf8'), 'concurrent');
  env.PROPOLIS_TEST_RACE = '0';
  env.PROPOLIS_INSTALL_DIR = bin;
  writeFileSync(binary, 'prior version');
  const existing = install();
  assert.notEqual(existing.status, 0);
  assert.match(existing.stderr, /propolis update/);
  assert.equal(readFileSync(binary, 'utf8'), 'prior version');
  assert.deepEqual(readdirSync(bin), [exe]);
  console.log('Verified initial install, reuse, integrity checks and no replacement on races.');
} finally {
  rmSync(directory, { recursive: true, force: true });
}

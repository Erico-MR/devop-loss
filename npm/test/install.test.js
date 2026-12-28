'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const zlib = require('node:zlib');
const { spawn } = require('node:child_process');
const {
  installBinary,
  parseChecksums,
  sha256Hex,
  extractBinaryFromTarGz,
} = require('../install');

function tarHeader(name, size) {
  const header = Buffer.alloc(512, 0);
  header.write(name, 0, 100, 'utf8');
  header.write('0000755\0', 100, 8, 'ascii');
  header.write('0000000\0', 108, 8, 'ascii');
  header.write('0000000\0', 116, 8, 'ascii');
  header.write(`${size.toString(8).padStart(11, '0')}\0`, 124, 12, 'ascii');
  header.write('00000000000\0', 136, 12, 'ascii');
  header.write('        ', 148, 8, 'ascii');
  header.write('0', 156, 1, 'ascii');
  header.write('ustar\0', 257, 6, 'ascii');
  header.write('00', 263, 2, 'ascii');
  let sum = 0;
  for (const byte of header) {
    sum += byte;
  }
  header.write(`${sum.toString(8).padStart(6, '0')}\0 `, 148, 8, 'ascii');
  return header;
}

function makeTarGz(entries) {
  const blocks = [];
  for (const [name, content] of entries) {
    const data = Buffer.from(content);
    blocks.push(tarHeader(name, data.length));
    blocks.push(data);
    const padding = (512 - (data.length % 512)) % 512;
    if (padding > 0) {
      blocks.push(Buffer.alloc(padding, 0));
    }
  }
  blocks.push(Buffer.alloc(1024, 0));
  return zlib.gzipSync(Buffer.concat(blocks));
}

function runNode(script, env, cwd) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [script], { cwd, env });
    let stderr = '';
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    child.on('close', (status) => resolve({ status, stderr }));
  });
}

function sink() {
  let text = '';
  return {
    write(chunk) {
      text += chunk;
    },
    toString() {
      return text;
    },
  };
}

function startServer(files) {
  return new Promise((resolve) => {
    const server = http.createServer((request, response) => {
      const name = request.url.replace(/^\//, '');
      if (files[name]) {
        response.writeHead(200, { 'content-type': 'application/octet-stream' });
        response.end(files[name]);
      } else {
        response.writeHead(404);
        response.end('not found');
      }
    });
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      resolve({ server, base: `http://127.0.0.1:${address.port}` });
    });
  });
}

test('parses checksum files', () => {
  const hash = 'a'.repeat(64);
  const map = parseChecksums(`${hash}  devop-loss-v0.1.0-x86_64-unknown-linux-gnu.tar.gz\nbad line\n`);
  assert.equal(map.get('devop-loss-v0.1.0-x86_64-unknown-linux-gnu.tar.gz'), hash);
});

test('extracts the binary from a tar.gz archive', () => {
  const archive = makeTarGz([
    ['devop-loss-v0.1.0-x86_64-unknown-linux-gnu/devop-loss', '#!/bin/sh\necho ok\n'],
  ]);
  const binary = extractBinaryFromTarGz(archive, 'devop-loss');
  assert.equal(binary.toString('utf8'), '#!/bin/sh\necho ok\n');
  assert.throws(() => extractBinaryFromTarGz(archive, 'missing'), /does not contain/);
});

test('downloads, verifies SHA-256 and installs the binary', async () => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'devop-loss-npm-'));
  const version = '9.9.9';
  const asset = `devop-loss-v${version}-x86_64-unknown-linux-gnu.tar.gz`;
  const archive = makeTarGz([['devop-loss', 'FAKE-BINARY']]);
  const checksums = Buffer.from(`${sha256Hex(archive)}  ${asset}\n`);
  const { server, base } = await startServer({
    [asset]: archive,
    'sha256sums.txt': checksums,
  });
  try {
    const stdout = sink();
    const stderr = sink();
    const result = await installBinary({
      env: { DEVOP_LOSS_HOME: temp, DEVOP_LOSS_DOWNLOAD_BASE: base },
      platform: 'linux',
      arch: 'x64',
      version,
      packageJson: { version },
      packageRoot: temp,
      cwd: temp,
      stdout,
      stderr,
    });
    assert.equal(result.status, 'installed');
    const content = fs.readFileSync(result.path, 'utf8');
    assert.equal(content, 'FAKE-BINARY');
    if (process.platform !== 'win32') {
      assert.equal(fs.statSync(result.path).mode & 0o777, 0o755);
    }
    assert.match(stdout.toString(), /SHA-256 verified/);
    assert.equal(stderr.toString(), '');
  } finally {
    server.close();
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('refuses a binary with a bad checksum', async () => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'devop-loss-npm-'));
  const version = '9.9.9';
  const asset = `devop-loss-v${version}-x86_64-unknown-linux-gnu.tar.gz`;
  const archive = makeTarGz([['devop-loss', 'FAKE-BINARY']]);
  const checksums = Buffer.from(`${'b'.repeat(64)}  ${asset}\n`);
  const { server, base } = await startServer({
    [asset]: archive,
    'sha256sums.txt': checksums,
  });
  try {
    await assert.rejects(
      installBinary({
        env: { DEVOP_LOSS_HOME: temp, DEVOP_LOSS_DOWNLOAD_BASE: base },
        platform: 'linux',
        arch: 'x64',
        version,
        packageJson: { version },
        packageRoot: temp,
        cwd: temp,
        stdout: sink(),
        stderr: sink(),
      }),
      /checksum mismatch/
    );
    const destination = path.join(temp, '.devop-loss', 'bin', `v${version}`, 'devop-loss');
    assert.equal(fs.existsSync(destination), false);
  } finally {
    server.close();
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('handles missing releases and unsupported platforms clearly', async () => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'devop-loss-npm-'));
  const version = '9.9.9';
  const { server, base } = await startServer({});
  try {
    const stderr = sink();
    const missing = await installBinary({
      env: { DEVOP_LOSS_HOME: temp, DEVOP_LOSS_DOWNLOAD_BASE: base },
      platform: 'linux',
      arch: 'x64',
      version,
      packageJson: { version },
      packageRoot: temp,
      cwd: temp,
      stdout: sink(),
      stderr,
    });
    assert.equal(missing.status, 'missing');
    assert.match(stderr.toString(), /could not download/);
    assert.match(stderr.toString(), /DEVOP_LOSS_BINARY/);

    const unsupportedStderr = sink();
    const unsupported = await installBinary({
      env: { DEVOP_LOSS_HOME: temp },
      platform: 'freebsd',
      arch: 'x64',
      version,
      packageJson: { version },
      packageRoot: temp,
      cwd: temp,
      stdout: sink(),
      stderr: unsupportedStderr,
    });
    assert.equal(unsupported.status, 'unsupported');
    assert.match(unsupportedStderr.toString(), /unsupported platform/);
  } finally {
    server.close();
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('postinstall exits non-zero when the binary could not be installed', async () => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'devop-loss-npm-'));
  const { server, base } = await startServer({});
  try {
    // Copy the installer into an isolated package root with no local release binary.
    const packageRoot = path.join(temp, 'package');
    const npmDir = path.join(packageRoot, 'npm');
    fs.mkdirSync(npmDir, { recursive: true });
    fs.writeFileSync(path.join(packageRoot, 'package.json'), JSON.stringify({ version: '9.9.9' }));
    for (const file of ['install.js', 'platform.js']) {
      fs.copyFileSync(path.join(__dirname, '..', file), path.join(npmDir, file));
    }
    const env = { ...process.env, DEVOP_LOSS_HOME: temp, DEVOP_LOSS_DOWNLOAD_BASE: base };
    delete env.DEVOP_LOSS_SKIP_DOWNLOAD;
    delete env.DEVOP_LOSS_BINARY;
    delete env.DEVOP_LOSS_LOCAL_BINARY;
    delete env.INIT_CWD;
    const installer = path.join(npmDir, 'install.js');
    const failed = await runNode(installer, env, temp);
    assert.equal(failed.status, 1, failed.stderr);
    assert.match(failed.stderr, /native binary was not installed/);
    assert.match(failed.stderr, /could not download/);

    const skipped = await runNode(installer, { ...env, DEVOP_LOSS_SKIP_DOWNLOAD: '1' }, temp);
    assert.equal(skipped.status, 0, skipped.stderr);
  } finally {
    server.close();
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('uses a local release build when present', async () => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'devop-loss-npm-'));
  const releaseDir = path.join(temp, 'target', 'release');
  fs.mkdirSync(releaseDir, { recursive: true });
  fs.writeFileSync(path.join(releaseDir, 'devop-loss'), 'LOCAL-BINARY');
  try {
    const result = await installBinary({
      env: { DEVOP_LOSS_HOME: temp },
      platform: 'linux',
      arch: 'x64',
      version: '9.9.9',
      packageJson: { version: '9.9.9' },
      packageRoot: temp,
      cwd: temp,
      stdout: sink(),
      stderr: sink(),
    });
    assert.equal(result.status, 'local');
    assert.equal(fs.readFileSync(result.path, 'utf8'), 'LOCAL-BINARY');
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

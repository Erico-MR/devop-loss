'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const {
  resolveTarget,
  archiveName,
  downloadBase,
  managedBinaryPath,
} = require('../platform');

test('resolves supported platform targets', () => {
  assert.equal(resolveTarget('linux', 'x64').target, 'x86_64-unknown-linux-gnu');
  assert.equal(resolveTarget('linux', 'arm64').target, 'aarch64-unknown-linux-gnu');
  assert.equal(resolveTarget('darwin', 'arm64').target, 'aarch64-apple-darwin');
  assert.equal(resolveTarget('win32', 'x64').exe, 'devop-loss.exe');
  assert.equal(resolveTarget('freebsd', 'x64'), null);
});

test('builds archive names and release download base', () => {
  assert.equal(
    archiveName('0.1.0', 'x86_64-unknown-linux-gnu'),
    'devop-loss-v0.1.0-x86_64-unknown-linux-gnu.tar.gz'
  );
  const pkg = { repository: { url: 'https://github.com/acme/devop-loss.git' } };
  assert.equal(downloadBase('1.2.3', pkg, {}), 'https://github.com/acme/devop-loss/releases/download/v1.2.3');
  assert.equal(
    downloadBase('1.2.3', pkg, { DEVOP_LOSS_DOWNLOAD_BASE: 'https://mirror.example/releases/' }),
    'https://mirror.example/releases'
  );
  assert.throws(() => downloadBase('1.0.0', { repository: 'not a repo' }, {}), /repository/);
});

test('uses a managed per-version install directory', () => {
  const env = { DEVOP_LOSS_HOME: '/tmp/devop-home' };
  const destination = managedBinaryPath('0.1.0', 'devop-loss', env);
  assert.equal(destination, path.join('/tmp/devop-home', '.devop-loss', 'bin', 'v0.1.0', 'devop-loss'));
});

'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { resolveBinary } = require('../launcher');

const launcher = path.join(__dirname, '..', 'launcher.js');

test('resolves DEVOP_LOSS_BINARY override and reports missing files', () => {
  const fake = path.join(os.tmpdir(), `devop-loss-fake-${process.pid}`);
  fs.writeFileSync(fake, 'x');
  try {
    const resolved = resolveBinary({ env: { DEVOP_LOSS_BINARY: fake } });
    assert.equal(resolved.source, 'env');
    assert.equal(resolved.path, path.resolve(fake));
  } finally {
    fs.rmSync(fake, { force: true });
  }
  assert.throws(
    () => resolveBinary({ env: { DEVOP_LOSS_BINARY: path.join(os.tmpdir(), 'missing-devop-loss') } }),
    /missing file/
  );
});

test('resolves the managed binary for the platform', () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'devop-loss-launcher-'));
  const managed = path.join(home, '.devop-loss', 'bin', 'v1.2.3', 'devop-loss');
  fs.mkdirSync(path.dirname(managed), { recursive: true });
  fs.writeFileSync(managed, 'x');
  try {
    const resolved = resolveBinary({
      env: { DEVOP_LOSS_HOME: home },
      platform: 'linux',
      arch: 'x64',
      version: '1.2.3',
      packageRoot: home,
    });
    assert.equal(resolved.source, 'managed');
    assert.equal(resolved.path, managed);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test('forwards arguments and exit code through the launcher', () => {
  const result = spawnSync(process.execPath, [launcher, '--version'], {
    env: { ...process.env, DEVOP_LOSS_BINARY: process.execPath },
    encoding: 'utf8',
  });
  assert.equal(result.status, 0);
  assert.match(result.stdout, /^v\d+\./);
});

test('fails clearly when no binary is installed', () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'devop-loss-launcher-'));
  const packageRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'devop-loss-package-'));
  try {
    // Use an isolated package root without a local target/release build.
    fs.mkdirSync(path.join(packageRoot, 'npm'));
    for (const file of ['launcher.js', 'platform.js']) {
      fs.copyFileSync(path.join(__dirname, '..', file), path.join(packageRoot, 'npm', file));
    }
    fs.writeFileSync(path.join(packageRoot, 'package.json'), JSON.stringify({ version: '0.0.0' }));
    const isolatedLauncher = path.join(packageRoot, 'npm', 'launcher.js');
    const env = { ...process.env, DEVOP_LOSS_HOME: home };
    delete env.DEVOP_LOSS_BINARY;
    delete env.DEVOP_LOSS_DOWNLOAD_BASE;
    const result = spawnSync(process.execPath, [isolatedLauncher, 'version'], {
      env,
      encoding: 'utf8',
    });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /DEVOP_LOSS_BINARY|No devop-loss binary/);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
    fs.rmSync(packageRoot, { recursive: true, force: true });
  }
});

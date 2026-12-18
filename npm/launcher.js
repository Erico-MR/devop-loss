#!/usr/bin/env node
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { resolveTarget, managedBinaryPath } = require('./platform');

function resolveBinary(options = {}) {
  const env = options.env || process.env;
  const platform = options.platform || process.platform;
  const arch = options.arch || process.arch;
  const packageRoot = options.packageRoot || path.resolve(__dirname, '..');
  const version = options.version || require('../package.json').version;

  if (env.DEVOP_LOSS_BINARY) {
    const configured = path.resolve(env.DEVOP_LOSS_BINARY);
    if (!fs.existsSync(configured)) {
      throw new Error(`DEVOP_LOSS_BINARY points to a missing file: ${configured}`);
    }
    return { path: configured, source: 'env' };
  }

  const target = resolveTarget(platform, arch);
  if (target) {
    const managed = managedBinaryPath(version, target.exe, env);
    if (fs.existsSync(managed)) {
      return { path: managed, source: 'managed' };
    }
    const local = path.join(packageRoot, 'target', 'release', target.exe);
    if (fs.existsSync(local)) {
      return { path: local, source: 'local' };
    }
  }

  const downloadBase = (env.DEVOP_LOSS_DOWNLOAD_BASE || 'the configured release URL').replace(
    /\/+$/,
    ''
  );
  const reason = target
    ? `No devop-loss binary for ${target.target} was found at ${managedBinaryPath(version, target.exe, env)}.`
    : `Unsupported platform ${platform}-${arch}.`;
  throw new Error(
    `${reason}\nInstall with the postinstall script (npm install -g devop-loss) while the release at ${downloadBase} is reachable, or set DEVOP_LOSS_BINARY to a local binary (for example after \`cargo build --release --locked\`).`
  );
}

function run(options = {}) {
  const args = options.args || process.argv.slice(2);
  const env = options.env || process.env;
  const stdio = options.stdio || 'inherit';
  let resolved;
  try {
    resolved = resolveBinary(options);
  } catch (error) {
    process.stderr.write(`devop-loss: ${error.message}\n`);
    process.exitCode = 1;
    return null;
  }
  const child = spawn(resolved.path, args, {
    stdio,
    env,
    windowsHide: false,
  });
  const forwarded = ['SIGINT', 'SIGTERM', 'SIGHUP'];
  for (const signal of forwarded) {
    try {
      process.on(signal, () => {
        try {
          child.kill(signal);
        } catch {
          // Child already exited.
        }
      });
    } catch {
      // Signal not supported on this platform.
    }
  }
  child.on('error', (error) => {
    process.stderr.write(`devop-loss: cannot execute ${resolved.path}: ${error.message}\n`);
    process.exit(1);
  });
  child.on('exit', (code, signal) => {
    if (signal) {
      try {
        process.kill(process.pid, signal);
      } catch {
        process.exit(1);
      }
    } else {
      process.exit(code === null ? 1 : code);
    }
  });
  return child;
}

if (require.main === module) {
  run();
}

module.exports = { resolveBinary, run };

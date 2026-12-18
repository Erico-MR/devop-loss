'use strict';

const os = require('node:os');
const path = require('node:path');

const TARGETS = {
  'linux-x64': { target: 'x86_64-unknown-linux-gnu', exe: 'devop-loss' },
  'linux-arm64': { target: 'aarch64-unknown-linux-gnu', exe: 'devop-loss' },
  'darwin-x64': { target: 'x86_64-apple-darwin', exe: 'devop-loss' },
  'darwin-arm64': { target: 'aarch64-apple-darwin', exe: 'devop-loss' },
  'win32-x64': { target: 'x86_64-pc-windows-msvc', exe: 'devop-loss.exe' },
};

function resolveTarget(platform = process.platform, arch = process.arch) {
  const entry = TARGETS[`${platform}-${arch}`];
  if (!entry) {
    return null;
  }
  return { ...entry, platform, arch };
}

function archiveName(version, target) {
  return `devop-loss-v${version}-${target}.tar.gz`;
}

function downloadBase(version, packageJson, env = process.env) {
  if (env.DEVOP_LOSS_DOWNLOAD_BASE) {
    return env.DEVOP_LOSS_DOWNLOAD_BASE.replace(/\/+$/, '');
  }
  const repository =
    (packageJson.repository && (packageJson.repository.url || packageJson.repository)) || '';
  const match = String(repository).match(/github\.com[/:]([^/]+)\/([^/]+?)(?:\.git)?\/?$/);
  if (!match) {
    throw new Error(
      'Cannot determine the GitHub repository from package.json repository.url; set DEVOP_LOSS_DOWNLOAD_BASE to the release download base URL.'
    );
  }
  return `https://github.com/${match[1]}/${match[2]}/releases/download/v${version}`;
}

function managedBinaryPath(version, exeName, env = process.env) {
  const home = env.DEVOP_LOSS_HOME || os.homedir();
  return path.join(home, '.devop-loss', 'bin', `v${version}`, exeName);
}

module.exports = {
  TARGETS,
  resolveTarget,
  archiveName,
  downloadBase,
  managedBinaryPath,
};

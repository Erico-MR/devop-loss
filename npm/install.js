'use strict';

const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const zlib = require('node:zlib');
const { resolveTarget, archiveName, downloadBase, managedBinaryPath } = require('./platform');

const MAX_ARCHIVE_BYTES = 128 * 1024 * 1024;
const DOWNLOAD_TIMEOUT_MS = 60_000;
const LOG_PREFIX = '[devop-loss]';

function log(stream, message) {
  stream.write(`${LOG_PREFIX} ${message}\n`);
}

function sha256Hex(buffer) {
  return crypto.createHash('sha256').update(buffer).digest('hex');
}

function parseChecksums(text) {
  const checksums = new Map();
  for (const rawLine of String(text).split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) {
      continue;
    }
    const match = line.match(/^([a-fA-F0-9]{64})\s+\*?(.+)$/);
    if (match) {
      const filename = match[2].trim();
      checksums.set(filename, match[1].toLowerCase());
      checksums.set(path.posix.basename(filename.replace(/\\/g, '/')), match[1].toLowerCase());
    }
  }
  return checksums;
}

function readTarString(buffer, start, length) {
  const slice = buffer.subarray(start, start + length);
  const end = slice.indexOf(0);
  const text = end === -1 ? slice.toString('utf8') : slice.subarray(0, end).toString('utf8');
  return text;
}

/**
 * Extracts the launcher's binary from a .tar.gz archive. Only regular files
 * are considered; directory and metadata entries are skipped.
 */
function extractBinaryFromTarGz(archive, exeName) {
  if (archive.length > MAX_ARCHIVE_BYTES) {
    throw new Error(`release archive is too large (${archive.length} bytes)`);
  }
  let tar;
  try {
    tar = zlib.gunzipSync(archive);
  } catch (error) {
    throw new Error(`release archive is not valid gzip data: ${error.message}`);
  }
  let offset = 0;
  while (offset + 512 <= tar.length) {
    const header = tar.subarray(offset, offset + 512);
    if (header.every((byte) => byte === 0)) {
      break;
    }
    const name = readTarString(tar, offset, 100);
    const sizeText = readTarString(tar, offset + 124, 12).trim();
    const size = sizeText ? parseInt(sizeText, 8) : 0;
    if (!Number.isFinite(size) || size < 0) {
      throw new Error('release archive contains an invalid tar entry size');
    }
    const typeFlag = String.fromCharCode(tar[offset + 156] || 0x30);
    const magic = readTarString(tar, offset + 257, 6);
    const prefix = magic.startsWith('ustar') ? readTarString(tar, offset + 345, 155) : '';
    const fullName = prefix ? `${prefix}/${name}` : name;
    const dataStart = offset + 512;
    const nextOffset = dataStart + Math.ceil(size / 512) * 512;
    if (nextOffset > tar.length) {
      throw new Error('release archive is truncated');
    }
    if (typeFlag === '0' || typeFlag === '\0') {
      const basename = path.posix.basename(fullName.replace(/\\/g, '/'));
      if (basename === exeName) {
        if (size === 0) {
          throw new Error(`release archive contains an empty ${exeName}`);
        }
        return Buffer.from(tar.subarray(dataStart, dataStart + size));
      }
    }
    offset = nextOffset;
  }
  throw new Error(`release archive does not contain ${exeName}`);
}

function writeExecutable(destination, content) {
  const directory = path.dirname(destination);
  fs.mkdirSync(directory, { recursive: true });
  const temporary = `${destination}.tmp-${process.pid}-${Date.now()}`;
  try {
    fs.writeFileSync(temporary, content, { mode: 0o755 });
    if (process.platform !== 'win32') {
      fs.chmodSync(temporary, 0o755);
    }
    fs.renameSync(temporary, destination);
  } catch (error) {
    try {
      fs.unlinkSync(temporary);
    } catch {
      // Ignore cleanup errors.
    }
    throw error;
  }
}

function findLocalReleaseBinary(exeName, env, roots) {
  const candidates = [];
  for (const root of roots) {
    if (!root) {
      continue;
    }
    candidates.push(path.join(root, 'target', 'release', exeName));
  }
  for (const candidate of candidates) {
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      return candidate;
    }
  }
  const configured = env.DEVOP_LOSS_LOCAL_BINARY;
  if (configured && fs.existsSync(configured) && fs.statSync(configured).isFile()) {
    return configured;
  }
  return null;
}

async function fetchBuffer(url, timeoutMs = DOWNLOAD_TIMEOUT_MS) {
  const response = await fetch(url, {
    redirect: 'follow',
    signal: AbortSignal.timeout(timeoutMs),
  });
  if (!response.ok) {
    const error = new Error(`HTTP ${response.status} for ${url}`);
    error.status = response.status;
    throw error;
  }
  const arrayBuffer = await response.arrayBuffer();
  return Buffer.from(arrayBuffer);
}

/**
 * Installs the native binary into a managed location. Returns a status object:
 * `installed`, `exists`, `local`, `env`, `skipped`, `unsupported` or `missing`.
 * A checksum mismatch throws: an unverified binary is never written or executed.
 */
async function installBinary(options = {}) {
  const env = options.env || process.env;
  const platform = options.platform || process.platform;
  const arch = options.arch || process.arch;
  const packageJson = options.packageJson || require('../package.json');
  const packageRoot = options.packageRoot || path.resolve(__dirname, '..');
  const stdout = options.stdout || process.stdout;
  const stderr = options.stderr || process.stderr;
  const version = options.version || packageJson.version;
  const fetchImpl = options.fetchImpl || fetchBuffer;
  const logFn = (message) => log(stdout, message);
  const warnFn = (message) => log(stderr, `warning: ${message}`);

  const target = resolveTarget(platform, arch);
  if (!target) {
    warnFn(
      `unsupported platform ${platform}-${arch}; prebuilt binaries exist for: ${Object.keys(require('./platform').TARGETS).join(', ')}`
    );
    return { status: 'unsupported', platform, arch };
  }

  if (env.DEVOP_LOSS_BINARY) {
    logFn(`using DEVOP_LOSS_BINARY=${env.DEVOP_LOSS_BINARY}; skipping download`);
    return { status: 'env' };
  }
  if (env.DEVOP_LOSS_SKIP_DOWNLOAD === '1') {
    logFn('DEVOP_LOSS_SKIP_DOWNLOAD=1; skipping binary download');
    return { status: 'skipped' };
  }

  const destination = managedBinaryPath(version, target.exe, env);
  if (fs.existsSync(destination)) {
    return { status: 'exists', path: destination };
  }

  const roots = [
    env.INIT_CWD,
    options.cwd || process.cwd(),
    packageRoot,
  ];
  const local = findLocalReleaseBinary(target.exe, env, roots);
  if (local) {
    writeExecutable(destination, fs.readFileSync(local));
    logFn(`installed native binary from local build: ${destination}`);
    return { status: 'local', path: destination, source: local };
  }

  const asset = archiveName(version, target.target);
  let base;
  try {
    base = downloadBase(version, packageJson, env);
  } catch (error) {
    warnFn(error.message);
    return { status: 'missing', reason: error.message };
  }

  let archive;
  let checksumsText;
  try {
    checksumsText = (await fetchImpl(`${base}/sha256sums.txt`)).toString('utf8');
    archive = await fetchImpl(`${base}/${asset}`);
  } catch (error) {
    const hint =
      'Set DEVOP_LOSS_BINARY to a local devop-loss binary, or build from source with `cargo build --release --locked`, or configure DEVOP_LOSS_DOWNLOAD_BASE / the GitHub repository for releases.';
    warnFn(`could not download ${asset} from ${base}: ${error.message}`);
    warnFn(hint);
    return { status: 'missing', reason: error.message, url: `${base}/${asset}` };
  }

  if (archive.length > MAX_ARCHIVE_BYTES) {
    throw new Error(`downloaded archive is too large (${archive.length} bytes)`);
  }
  const checksums = parseChecksums(checksumsText);
  const expected = checksums.get(asset) || checksums.get(path.posix.basename(asset));
  if (!expected) {
    throw new Error(`no SHA-256 checksum found for ${asset} in sha256sums.txt`);
  }
  const actual = sha256Hex(archive);
  if (actual !== expected) {
    throw new Error(
      `SHA-256 checksum mismatch for ${asset}: expected ${expected}, got ${actual}; refusing to install an unverified binary`
    );
  }
  const binary = extractBinaryFromTarGz(archive, target.exe);
  writeExecutable(destination, binary);
  logFn(`installed native binary ${asset} (SHA-256 verified): ${destination}`);
  return { status: 'installed', path: destination, sha256: actual };
}

async function main() {
  try {
    const result = await installBinary();
    if (result.status === 'missing' || result.status === 'unsupported') {
      log(
        process.stderr,
        'error: the devop-loss native binary was not installed. Fix the download problem above, or set DEVOP_LOSS_BINARY=/path/to/devop-loss, or skip with DEVOP_LOSS_SKIP_DOWNLOAD=1, then install again.'
      );
      process.exitCode = 1;
    }
  } catch (error) {
    log(process.stderr, `error: ${error.message}`);
    process.exitCode = 1;
  }
}

if (require.main === module) {
  main();
}

module.exports = {
  installBinary,
  parseChecksums,
  sha256Hex,
  extractBinaryFromTarGz,
  writeExecutable,
  findLocalReleaseBinary,
};

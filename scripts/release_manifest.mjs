#!/usr/bin/env node
/**
 * Daumhost Release Manifest Builder, Ed25519 Signer & Verifier (zero external deps).
 *
 * Subcommands:
 *   keygen [--out-private <path>]
 *       Generate a new Ed25519 keypair. Never commit the private key to git!
 *       Paste the private key PEM into GitHub Actions Secret: DAUMHOST_RELEASE_PRIVATE_KEY.
 *
 *   pubkey
 *       Derive SPKI public key PEM from env DAUMHOST_RELEASE_PRIVATE_KEY and print to stdout.
 *
 *   build --version <ver> --channel <stable|preview> --assets-dir <dir> --out <release.json> [--checksums <SHA256SUMS.txt>]
 *       Scan release assets, compute SHA-256 & byte sizes, build multi-platform manifest,
 *       sign with Ed25519 private key from env DAUMHOST_RELEASE_PRIVATE_KEY, and self-verify.
 *
 *   verify --manifest <release.json> --assets-dir <dir> [--pubkey <path>]
 *       Verify Ed25519 signature and every listed asset's SHA-256 & byte size.
 */
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

// Map release asset filename -> { target (install relative path), platform, executable }
const PLATFORM_ASSET_RULES = [
  { asset: 'daumhostd-windows-x86_64.exe', target: 'daumhostd.exe', platform: 'windows-x86_64', executable: true },
  { asset: 'daumhost-windows-x86_64.exe', target: 'daumhost.exe', platform: 'windows-x86_64', executable: true },
  { asset: 'daumhost-bridge-windows-x86_64.exe', target: 'daumhost-bridge.exe', platform: 'windows-x86_64', executable: true },
  { asset: 'daumhost-desktop-windows-x86_64.exe', target: 'daumhost-desktop.exe', platform: 'windows-x86_64', executable: true },
  { asset: 'daumhostd-linux-x86_64', target: 'daumhostd', platform: 'linux-x86_64', executable: true },
  { asset: 'daumhost-linux-x86_64', target: 'daumhost', platform: 'linux-x86_64', executable: true },
  { asset: 'daumhost-bridge-linux-x86_64', target: 'daumhost-bridge', platform: 'linux-x86_64', executable: true },
  { asset: 'daumhost-desktop-linux-x86_64', target: 'daumhost-desktop', platform: 'linux-x86_64', executable: true },
];

function parseArgs(argv) {
  const args = { _: [] };
  for (let i = 0; i < argv.length; i++) {
    const cur = argv[i];
    if (cur.startsWith('--')) {
      const key = cur.slice(2);
      const next = argv[i + 1];
      if (next && !next.startsWith('--')) {
        args[key] = next;
        i++;
      } else {
        args[key] = true;
      }
    } else {
      args._.push(cur);
    }
  }
  return args;
}

function loadPrivateKeyFromEnv() {
  const raw = (process.env.DAUMHOST_RELEASE_PRIVATE_KEY || '').trim();
  if (!raw) {
    throw new Error(
      'Missing environment variable DAUMHOST_RELEASE_PRIVATE_KEY. Configure it in GitHub Actions Secrets (never commit private keys to git).'
    );
  }
  // Support both raw PEM (multiline or \n-escaped) and base64-encoded PEM
  let pem = raw;
  if (!pem.includes('BEGIN PRIVATE KEY')) {
    const decoded = Buffer.from(pem, 'base64').toString('utf8').trim();
    if (decoded.includes('BEGIN PRIVATE KEY')) {
      pem = decoded;
    }
  }
  pem = pem.replace(/\\n/g, '\n');
  return crypto.createPrivateKey({ key: pem, format: 'pem' });
}

function sha256File(filePath) {
  const buf = fs.readFileSync(filePath);
  return {
    size: buf.length,
    sha256: crypto.createHash('sha256').update(buf).digest('hex'),
  };
}

function cmdKeygen(args) {
  const { publicKey, privateKey } = crypto.generateKeyPairSync('ed25519');
  const privPem = privateKey.export({ type: 'pkcs8', format: 'pem' }).toString();
  const pubPem = publicKey.export({ type: 'spki', format: 'pem' }).toString();

  if (args['out-private']) {
    const outPath = path.resolve(args['out-private']);
    fs.writeFileSync(outPath, privPem, { mode: 0o600 });
    console.error(`Private key written to ${outPath} (mode 0600). Do NOT commit this file.`);
  } else {
    console.log('# === PRIVATE KEY (Add to GitHub Secret: DAUMHOST_RELEASE_PRIVATE_KEY) ===');
    console.log(privPem.trim());
    console.log('');
  }
  console.log('# === PUBLIC KEY (Optional: embed in crates/daumhost-core/src/update.rs) ===');
  console.log(pubPem.trim());
}

function cmdPubkey() {
  const privateKey = loadPrivateKeyFromEnv();
  const publicKey = crypto.createPublicKey(privateKey);
  const pubPem = publicKey.export({ type: 'spki', format: 'pem' }).toString();
  process.stdout.write(pubPem);
}

// The prefix describes the directory; Vite's hashed filename is opaque.
function webTarget(asset) {
  if (asset === 'web__index.html') return 'web/index.html';
  const match = /^web__assets__([A-Za-z0-9._-]+)$/.exec(asset);
  if (!match || match[1] === '.' || match[1] === '..') {
    throw new Error(`Unsupported web release asset: ${asset}`);
  }
  return `web/assets/${match[1]}`;
}

function verifyWebEntry(files, readAsset) {
  if (!Object.keys(files).some((key) => key.startsWith('web/'))) return;
  const entry = files['web/index.html'];
  if (!entry) throw new Error('Web release is missing web/index.html');
  const index = readAsset(entry.asset || 'web/index.html');
  const refs = Array.from(index.matchAll(/\b(?:href|src)=["']\/?(assets\/[^"'?#]+)(?:[?#][^"']*)?["']/g), (m) => m[1]);
  if (!refs.some((r) => r.endsWith('.css')) || !refs.some((r) => r.endsWith('.js'))) {
    throw new Error('Web entry must reference a stylesheet and JavaScript bundle');
  }
  for (const rel of refs) {
    if (!files[`web/${rel}`]) throw new Error(`Web entry references a missing install path: web/${rel}`);
  }
}

function cmdBuild(args) {
  const version = String(args.version || '').trim().replace(/^v/, '');
  const channel = String(args.channel || 'stable').trim().toLowerCase();
  const assetsDir = args['assets-dir'];
  const outPath = args.out;
  const checksumsPath = args.checksums;

  if (!version) throw new Error('--version is required');
  if (!['stable', 'preview'].includes(channel)) {
    throw new Error('--channel must be stable or preview');
  }
  if (!assetsDir || !fs.existsSync(assetsDir)) {
    throw new Error(`--assets-dir does not exist: ${assetsDir}`);
  }
  if (!outPath) throw new Error('--out is required');

  const privateKey = loadPrivateKeyFromEnv();
  const publicKey = crypto.createPublicKey(privateKey);

  const files = {};
  for (const rule of PLATFORM_ASSET_RULES) {
    const fullPath = path.join(assetsDir, rule.asset);
    if (!fs.existsSync(fullPath)) continue;
    const { size, sha256 } = sha256File(fullPath);
    files[rule.target] = {
      sha256,
      size,
      asset: rule.asset,
      platform: rule.platform,
      executable: rule.executable,
    };
  }
  // Cross-platform web bundle assets staged as web__index.html, web__assets__*.js, etc.
  for (const entry of fs.readdirSync(assetsDir)) {
    if (!entry.startsWith('web__')) continue;
    const fullPath = path.join(assetsDir, entry);
    if (!fs.statSync(fullPath).isFile()) continue;
    const target = webTarget(entry);
    const { size, sha256 } = sha256File(fullPath);
    files[target] = {
      sha256,
      size,
      asset: entry,
      executable: false,
    };
  }

  verifyWebEntry(files, (entry) => fs.readFileSync(path.join(assetsDir, entry), 'utf8'));

  const matchedCount = Object.keys(files).length;
  if (matchedCount === 0) {
    throw new Error(`No recognized platform binaries found in ${assetsDir}`);
  }

  const manifestObj = {
    name: 'daumhost',
    version,
    channel,
    published: new Date().toISOString(),
    files,
  };
  const manifestJson = JSON.stringify(manifestObj);
  const signature = crypto.sign(null, Buffer.from(manifestJson, 'utf8'), privateKey).toString('base64');

  // Immediate self-verification
  const ok = crypto.verify(
    null,
    Buffer.from(manifestJson, 'utf8'),
    publicKey,
    Buffer.from(signature, 'base64')
  );
  if (!ok) {
    throw new Error('Internal error: self-verification of Ed25519 signature failed');
  }

  const envelope = { manifest: manifestJson, signature };
  fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
  fs.writeFileSync(outPath, JSON.stringify(envelope, null, 2) + '\n', 'utf8');

  if (checksumsPath) {
    const entries = fs
      .readdirSync(assetsDir)
      .filter((name) => {
        const st = fs.statSync(path.join(assetsDir, name));
        return st.isFile() && name !== path.basename(checksumsPath) && name !== path.basename(outPath);
      })
      .sort();
    const lines = entries.map((name) => {
      const { sha256 } = sha256File(path.join(assetsDir, name));
      return `${sha256}  ${name}`;
    });
    fs.writeFileSync(checksumsPath, lines.join('\n') + '\n', 'utf8');
  }

  console.log(
    `Built and signed ${outPath} (version=${version}, channel=${channel}, manifest_entries=${matchedCount})`
  );
}

function cmdVerify(args) {
  const manifestPath = args.manifest;
  const assetsDir = args['assets-dir'];
  if (!manifestPath || !fs.existsSync(manifestPath)) {
    throw new Error(`--manifest not found: ${manifestPath}`);
  }

  let pubPem = '';
  if (args.pubkey) {
    pubPem = fs.readFileSync(args.pubkey, 'utf8');
  } else if (process.env.DAUMHOST_RELEASE_PUBLIC_KEY) {
    pubPem = process.env.DAUMHOST_RELEASE_PUBLIC_KEY.replace(/\\n/g, '\n');
  } else if (process.env.DAUMHOST_RELEASE_PRIVATE_KEY) {
    const priv = loadPrivateKeyFromEnv();
    pubPem = crypto.createPublicKey(priv).export({ type: 'spki', format: 'pem' }).toString();
  } else {
    throw new Error('Provide --pubkey <file> or env DAUMHOST_RELEASE_PUBLIC_KEY / DAUMHOST_RELEASE_PRIVATE_KEY');
  }

  const envelope = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  const publicKey = crypto.createPublicKey({ key: pubPem, format: 'pem' });
  const sigOk = crypto.verify(
    null,
    Buffer.from(envelope.manifest, 'utf8'),
    publicKey,
    Buffer.from(envelope.signature, 'base64')
  );
  if (!sigOk) {
    throw new Error('Ed25519 signature verification FAILED');
  }

  const manifest = JSON.parse(envelope.manifest);
  if (manifest.name !== 'daumhost' || !manifest.version) {
    throw new Error('Invalid manifest metadata');
  }

  if (assetsDir) {
    for (const [relPath, entry] of Object.entries(manifest.files || {})) {
      const assetName = entry.asset || relPath;
      const fullPath = path.join(assetsDir, assetName);
      if (!fs.existsSync(fullPath)) {
        throw new Error(`Missing asset in ${assetsDir}: ${assetName}`);
      }
      const { size, sha256 } = sha256File(fullPath);
      if (size !== entry.size) {
        throw new Error(`Size mismatch for ${assetName}: expected ${entry.size}, got ${size}`);
      }
      if (sha256 !== entry.sha256) {
        throw new Error(`SHA-256 mismatch for ${assetName}: expected ${entry.sha256}, got ${sha256}`);
      }
    }
    verifyWebEntry(manifest.files || {}, (entry) => fs.readFileSync(path.join(assetsDir, entry), 'utf8'));
  }

  console.log(
    `Verified ${manifestPath}: Ed25519 signature OK, version=${manifest.version}, channel=${manifest.channel}, files=${Object.keys(manifest.files || {}).length}`
  );
}

const args = parseArgs(process.argv.slice(2));
const cmd = args._[0];

try {
  if (cmd === 'keygen') cmdKeygen(args);
  else if (cmd === 'pubkey') cmdPubkey();
  else if (cmd === 'build') cmdBuild(args);
  else if (cmd === 'verify') cmdVerify(args);
  else {
    console.error('Usage: node scripts/release_manifest.mjs <keygen|pubkey|build|verify> [options]');
    process.exit(2);
  }
} catch (err) {
  console.error(`[release_manifest] ERROR: ${err.message}`);
  process.exit(1);
}

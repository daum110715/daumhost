#!/usr/bin/env node
/**
 * Formal acceptance check for portable release archives (.tar.gz / .zip) and installers.
 * Verifies:
 *  - Required executables and web/index.html exist WITHOUT a leading "./" prefix.
 *  - Extracting the "web" subtree directly (as release.yml does) succeeds and yields web/index.html.
 *  - On Windows, NSIS (.exe) and MSI (.msi) installers are present alongside the portable .zip.
 */
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const args = process.argv.slice(2);
const getArg = (name) => {
  const idx = args.indexOf(name);
  return idx >= 0 ? args[idx + 1] : undefined;
};

const platform = getArg("--platform"); // linux | windows
const archive = getArg("--archive");
const installersDir = getArg("--installers-dir");

if (!platform || !archive) {
  console.error("Usage: node scripts/verify_release_archive.mjs --platform <linux|windows> --archive <path> [--installers-dir <dir>]");
  process.exit(1);
}
if (!fs.existsSync(archive)) {
  console.error(`Archive not found: ${archive}`);
  process.exit(1);
}

const normalize = (p) => p.replace(/\\/g, "/").trim();

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "daumhost-archive-check-"));
try {
  let entries = [];
  if (platform === "linux") {
    const out = execFileSync("tar", ["-tzf", archive], { encoding: "utf8" });
    entries = out.split(/\r?\n/).map(normalize).filter(Boolean);
    const required = [
      "daumhostd",
      "daumhost",
      "daumhost-bridge",
      "daumhost-desktop",
      "web/index.html",
    ];
    for (const e of entries) {
      if (e.startsWith("./")) {
        throw new Error(`Archive entry must not have a leading "./" prefix: ${e}`);
      }
    }
    for (const req of required) {
      if (!entries.includes(req)) {
        throw new Error(`Missing required Linux archive entry "${req}". Found: ${entries.join(", ")}`);
      }
    }
    // Verify the exact extraction command used by release.yml sign-and-publish job
    const webOut = path.join(tmpDir, "web-extract");
    fs.mkdirSync(webOut, { recursive: true });
    execFileSync("tar", ["-xzf", archive, "-C", webOut, "web"]);
    const extractedIndex = path.join(webOut, "web", "index.html");
    if (!fs.existsSync(extractedIndex)) {
      throw new Error(`Direct tar extraction of "web" did not produce ${extractedIndex}`);
    }
    console.log(`Linux archive OK: ${archive} (${entries.length} entries, direct 'web' extract verified)`);
  } else if (platform === "windows") {
    const psList = `Add-Type -AssemblyName System.IO.Compression.FileSystem; $z=[System.IO.Compression.ZipFile]::OpenRead('${archive.replace(/'/g, "''")}'); $z.Entries | ForEach-Object { $_.FullName }; $z.Dispose()`;
    const out = execFileSync("pwsh", ["-NoProfile", "-Command", psList], { encoding: "utf8" });
    entries = out.split(/\r?\n/).map(normalize).filter(Boolean);
    const required = [
      "daumhostd.exe",
      "daumhost.exe",
      "daumhost-bridge.exe",
      "daumhost-desktop.exe",
      "web/index.html",
    ];
    for (const e of entries) {
      if (e.startsWith("./")) {
        throw new Error(`Archive entry must not have a leading "./" prefix: ${e}`);
      }
    }
    for (const req of required) {
      if (!entries.includes(req)) {
        throw new Error(`Missing required Windows archive entry "${req}". Found: ${entries.join(", ")}`);
      }
    }
    const webOut = path.join(tmpDir, "win-extract");
    fs.mkdirSync(webOut, { recursive: true });
    execFileSync("pwsh", ["-NoProfile", "-Command", `Expand-Archive -Path '${archive.replace(/'/g, "''")}' -DestinationPath '${webOut.replace(/'/g, "''")}' -Force`]);
    const extractedIndex = path.join(webOut, "web", "index.html");
    if (!fs.existsSync(extractedIndex)) {
      throw new Error(`Expand-Archive did not produce ${extractedIndex}`);
    }
    if (installersDir) {
      const files = fs.readdirSync(installersDir);
      const hasNsis = files.some((f) => f.toLowerCase().endsWith(".exe"));
      const hasMsi = files.some((f) => f.toLowerCase().endsWith(".msi"));
      if (!hasNsis) throw new Error(`Missing Windows NSIS installer (.exe) in ${installersDir}`);
      if (!hasMsi) throw new Error(`Missing Windows MSI installer (.msi) in ${installersDir}`);
      console.log(`Windows installers OK: ${files.filter((f) => /\.(exe|msi)$/i.test(f)).join(", ")}`);
    }
    console.log(`Windows archive OK: ${archive} (${entries.length} entries, Expand-Archive verified)`);
  } else {
    throw new Error(`Unsupported platform: ${platform}`);
  }
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true });
}

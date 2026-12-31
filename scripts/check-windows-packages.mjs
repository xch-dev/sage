import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';

// Windows doesn't come with the Visual C++ runtime, so Sage can't start on a clean PC if a packaged
// program needs it. Requires 7-Zip, which can unpack both kinds of installer.
assert.equal(
  process.argv.length,
  3,
  'Usage: node scripts/check-windows-packages.mjs <bundle-directory>',
);
const bundleDir = resolve(process.argv[2]);

const RUNTIME_DLL = /^(vcruntime|msvcp)\d+.*\.dll$/i;

const IMPORTS = { directory: 1, entrySize: 20, nameOffset: 12 };
const DELAY_IMPORTS = { directory: 13, entrySize: 32, nameOffset: 4 };

/** Lists the DLLs a Windows program loads, or returns null if the file isn't one. */
function importedDlls(file) {
  const data = readFileSync(file);
  if (data.length < 64 || data.toString('latin1', 0, 2) !== 'MZ') return null;

  const header = data.readUInt32LE(60);
  assert.equal(data.toString('latin1', header, header + 4), 'PE\0\0', file);
  const optionalHeader = header + 24;
  const is64Bit = data.readUInt16LE(optionalHeader) === 0x20b;
  const directories = optionalHeader + (is64Bit ? 112 : 96);
  const sections = optionalHeader + data.readUInt16LE(header + 20);
  const sectionCount = data.readUInt16LE(header + 6);

  const fileOffset = (address) => {
    for (let i = 0; i < sectionCount; i++) {
      const section = sections + i * 40;
      const start = data.readUInt32LE(section + 12);
      const size = data.readUInt32LE(section + 16);
      if (address >= start && address < start + size) {
        return address - start + data.readUInt32LE(section + 20);
      }
    }
    throw new Error(`${file} has an import outside its sections`);
  };

  return [IMPORTS, DELAY_IMPORTS].flatMap((table) => {
    const names = [];
    const address = data.readUInt32LE(directories + table.directory * 8);
    if (address === 0) return names;
    for (let entry = fileOffset(address); ; entry += table.entrySize) {
      const nameAddress = data.readUInt32LE(entry + table.nameOffset);
      if (nameAddress === 0) return names;
      const name = fileOffset(nameAddress);
      names.push(data.toString('latin1', name, data.indexOf(0, name)));
    }
  });
}

function checkPackage(file, mainProgram) {
  const contents = mkdtempSync(join(tmpdir(), 'sage-windows-package-'));
  try {
    execFileSync('7z', ['x', '-y', `-o${contents}`, file], { stdio: 'pipe' });

    let foundMainProgram = false;
    for (const entry of readdirSync(contents, {
      recursive: true,
      withFileTypes: true,
    })) {
      if (!entry.isFile()) continue;
      const dlls = importedDlls(join(entry.parentPath, entry.name));
      if (!dlls) continue;

      if (entry.name === mainProgram) {
        assert.notEqual(
          dlls.length,
          0,
          `sage-tauri.exe in ${basename(file)} imports nothing`,
        );
        foundMainProgram = true;
      }
      const runtimeDlls = dlls.filter((dll) => RUNTIME_DLL.test(dll));
      assert.equal(
        runtimeDlls.length,
        0,
        `${entry.name === mainProgram ? 'sage-tauri.exe' : entry.name} in ${basename(file)} needs the Visual C++ runtime: ${runtimeDlls.join(', ')}`,
      );
    }
    assert(foundMainProgram, `${basename(file)} has no sage-tauri.exe`);
  } finally {
    rmSync(contents, { recursive: true, force: true });
  }
  console.log(`Windows package checks passed: ${file}`);
}

// Tauri's MSI template gives sage-tauri.exe the ID "Path", which is the name 7-Zip unpacks it under.
for (const [directory, extension, mainProgram] of [
  ['msi', '.msi', 'Path'],
  ['nsis', '.exe', 'sage-tauri.exe'],
]) {
  const packages = readdirSync(join(bundleDir, directory)).filter((name) =>
    name.endsWith(extension),
  );
  assert.notEqual(packages.length, 0, `No ${extension} in ${bundleDir}`);
  for (const name of packages) {
    checkPackage(join(bundleDir, directory, name), mainProgram);
  }
}

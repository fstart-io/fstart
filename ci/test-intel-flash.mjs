// Exercise a descriptor-mode Intel bundle's optional full-ROM input. The
// synthetic SPI image is generated from the bundle's FlashLayout; no vendor
// firmware is needed or booted.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';

export function testIntelFlash({ assembler, outputs, key, temporary, native, archive, keyPath, settings }) {
  const digest = b => createHash('sha256').update(b).digest('hex');
  const input = path.join(temporary, 'synthetic-intel.rom');
  execFileSync(native, ['synthetic-donor', '--bundle', archive, '--out', input], { stdio: 'inherit' });
  const vendor = fs.readFileSync(input);

  // Move FLREG1 (BIOS) base by one page first: the same flash size and a
  // recognizable signature are not enough.
  const shifted = Buffer.from(vendor);
  shifted.writeUInt32LE(shifted.readUInt32LE(0x44) + 1, 0x44);
  assert.throws(() => assembler.inspectIntelFlash(shifted), /bios region mismatch/);
  assembler.setIntelFlash(shifted);
  const rejected = JSON.parse(assembler.factoryFit('1', '0', key));
  assert.equal(rejected.plain.status, 'unmeasured');
  assert.match(rejected.plain.reason, /bios region mismatch/);

  const regions = JSON.parse(assembler.inspectIntelFlash(vendor));
  const biosStart = 0x500000;
  assert.deepEqual(regions.find(([name]) => name === 'Bios'), ['Bios', biosStart, 0x300000]);
  const out = fs.mkdtempSync(path.join(temporary, 'intel-full-'));
  execFileSync(native, ['compose-bundle', '--bundle', archive, '--signing-key', keyPath, '--intel-flash', input, '--out', out,
    ...settings.flatMap(([option, value]) => ['--setting', `${option}=${value}`])], { stdio: 'inherit' });
  assembler.setIntelFlash(vendor);
  assert.equal(JSON.parse(assembler.factoryFit('1', '0', key)).plain.status, 'fits');
  const withFlash = assembler.assemble(key);
  const name = 'lenovo-x201-full.rom';
  assert(!outputs.has(name));
  const full = Buffer.from(withFlash.get(name));
  assert.equal(full.length, vendor.length);
  assert.deepEqual(full.subarray(0, biosStart), vendor.subarray(0, biosStart));
  assert.deepEqual(full.subarray(biosStart), Buffer.from(outputs.get('lenovo-x201-8m.pflash')).subarray(biosStart));
  assert.deepEqual(fs.readdirSync(out).sort(), [...withFlash.keys()].sort());
  for (const [file, bytes] of withFlash) assert.deepEqual(Buffer.from(bytes), fs.readFileSync(path.join(out, file)), file);
  const report = JSON.parse(Buffer.from(withFlash.get('assembly-report.json')));
  assert.equal(report.intel_flash.sha256, digest(vendor));
  assert.equal(report.outputs[name].sha256, digest(full));
  for (const [kind, offset, size] of regions.filter(([kind]) => kind !== 'Bios')) {
    assert.deepEqual(report.intel_flash.preserved_regions.find(r => r.region === kind.toLowerCase()),
      { region: kind.toLowerCase(), offset, size, sha256: digest(vendor.subarray(offset, offset + size)) });
  }
  assembler.clear();
  assert(!assembler.assemble(key).has(name), 'removed vendor file must not be reused');
}

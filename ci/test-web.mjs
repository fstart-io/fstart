// Execute real wasm-bindgen bindings in Node and compare to native assembly.
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import assert from 'node:assert/strict';
import { generateKeyPairSync } from 'node:crypto';
import { createRequire } from 'node:module';
import { execFileSync } from 'node:child_process';
import { testAmdDonor } from './test-amd-donor.mjs';
import { testIntelFlash } from './test-intel-flash.mjs';
import { testNamedInput } from './test-named-input.mjs';
import { testSlotLayouts } from './test-slot-layouts.mjs';
const [directory, bindings, native] = process.argv.slice(2).map(p => path.resolve(p));
const { ImageAssembler, bundleFormatVersion } = createRequire(import.meta.url)(bindings);
const catalog = JSON.parse(fs.readFileSync(path.join(directory, 'catalog.json')));
assert.equal(catalog.format_version, bundleFormatVersion());
const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'fstart-web-test-'));
const key = generateKeyPairSync('ec', { namedCurve: 'P-384' }).privateKey.export({ type: 'pkcs8', format: 'der' });
const keyPath = path.join(temporary, 'key.der');
fs.writeFileSync(keyPath, key);
let comparedIntel = false;
let compared = 0;
let suppliedInput = false;
let comparedDonor = false;
const slotCases = [];
const requiredSupport = process.env.FSTART_REQUIRE_SLOT_CASES;
const stock = new Set(['qemu-q35', 'gigabyte-mj11-ec1', 'lenovo-x201', 'intel-d510mo']);
assert.throws(() => new ImageAssembler(new Uint8Array([0, 1, 2])));
try {
  for (const build of catalog.builds) {
    const archive = path.join(directory, build.asset);
    const assembler = new ImageAssembler(fs.readFileSync(archive));
    try {
      const manifest = JSON.parse(assembler.manifest());
      assert.equal(manifest.format_version, catalog.format_version);
      assert.equal(manifest.revision, catalog.revision);
      assert.equal(manifest.board, build.board);
      assert.equal(manifest.payload, build.payload);
      for (const stage of manifest.stages) assert(assembler.binary(stage.run_path).length > 0);
      if (build.donor_required) assert.throws(() => assembler.assemble(key), /requires a local vendor BIOS/);
      const { support } = JSON.parse(assembler.slotSupport());
      const needCase = support === requiredSupport && !slotCases.some(test => test.support === support && test.passed.length === 2);
      const testSlots = support === 'factory-only' ? build.payload === 'halt'
        : ['uefi', 'uefi-ui'].includes(build.payload) && (stock.has(build.board) || needCase);
      // Every build that needs no file from the user is assembled both
      // ways. Vendor images remain local: the AMD builds are exercised when
      // their donor is supplied (a dual-generation SP3 donor, a
      // one-generation one, the S8040's vendor download for Siena, an Onyx
      // flash backup for Genoa).
      let donor;
      if (build.board === 'gigabyte-mj11-ec1') donor = process.env.FSTART_TEST_DONOR;
      else if (build.board.startsWith('tyan-s8030')) donor = process.env.FSTART_TEST_SP3_DONOR;
      else if (build.board === 'amd-ethanolx') donor = process.env.FSTART_TEST_ETHANOLX_DONOR;
      else if (build.board === 'tyan-s8040') donor = process.env.FSTART_TEST_S8040_DONOR;
      else if (build.board === 'amd-onyx') donor = process.env.FSTART_TEST_ONYX_DONOR;
      else if (build.board === 'msi-s4056') donor = process.env.FSTART_TEST_S4056_DONOR;
      if (build.board === 'qemu-aarch64' && build.payload === 'uefi' && build.image_error == null) {
        // The same TF-A and linked firmware as the QEMU boot and published bundle.
        const file = process.env.FSTART_TEST_BL31;
        assert(file, 'set FSTART_TEST_BL31 to the QEMU boot asset aarch64/bl31.bin');
        const firmware = fs.readFileSync(file);
        assembler.checkInput('firmware', firmware);
        assembler.setInput('firmware', firmware);
        const slots = testSlotLayouts({ assembler, build, key, temporary, native, archive, keyPath,
          settings: [], inputArgs: ['--input', `firmware=${file}`] });
        assert.equal(slots.support, 'factory-only');
        assert.deepEqual(slots.passed, ['ro-a', 'ro-a-b']);
        slotCases.push(slots);
        compared++;
      } else if (build.board === 'qemu-armv7' && build.payload === 'linux' && build.image_error == null) {
        testNamedInput({ assembler, build, manifest, key, temporary, native, archive, keyPath });
        suppliedInput = true;
        compared++;
      } else if (build.inputs.length === 0 && build.image_error == null && build.donor_required && donor) {
        const rawDonorPath = build.board === 'gigabyte-mj11-ec1' ? process.env.FSTART_TEST_DONOR_RAW : undefined;
        const slots = testAmdDonor({
          assembler, build, manifest, key, temporary, native, archive, keyPath,
          donorPath: donor, rawDonorPath, testSlots,
        });
        if (slots) slotCases.push(slots);
        if (build.board === 'gigabyte-mj11-ec1') comparedDonor = true;
        compared++;
      } else if (build.inputs.length === 0 && build.image_error == null && !build.donor_required) {
        // A build whose options live in its image starts with one set.
        const settings = [];
        const choice = (manifest.plan.options?.options ?? []).find(o => !o.unavailable && o.kind.enum);
        if (build.settings && choice) {
          const label = choice.kind.enum[choice.kind.enum.length - 1].label;
          assembler.setSetting(choice.key, label);
          settings.push([choice.key, label]);
        }
        const outputs = assembler.assemble(key);
        // Without a key, Web Crypto supplies an ephemeral one.
        if (compared === 0) assert(assembler.assemble(undefined).size > 0);
        const out = path.join(temporary, `${build.board}-${build.payload}`);
        const args = ['compose-bundle', '--bundle', archive, '--out', out, '--signing-key', keyPath,
          ...settings.flatMap(([option, value]) => ['--setting', `${option}=${value}`])];
        execFileSync(native, args, { stdio: 'inherit' });
        assert.deepEqual(fs.readdirSync(out).sort(), [...outputs.keys()].sort());
        for (const [name, bytes] of outputs) assert.deepEqual(Buffer.from(bytes), fs.readFileSync(path.join(out, name)), `${build.board}: ${name}`);
        if (build.board === 'lenovo-x201' && ['uefi', 'uefi-ui'].includes(build.payload)) {
          testIntelFlash({ assembler, outputs, key, temporary, native, archive, keyPath, settings });
          comparedIntel = true;
        }
        if (testSlots) {
          const slots = testSlotLayouts({ assembler, build, key, temporary, native, archive, keyPath, settings });
          if (build.board === 'qemu-q35' && build.payload === 'uefi') {
            assert.equal(slots.support, 'emulated');
            assert.deepEqual(slots.passed, ['ro-a', 'ro-a-b'], slots.name);
          }
          slotCases.push(slots);
        }
        compared++;
      }
    } finally { assembler.free(); }
  }
  assert(compared > 0, 'no native/WASM parity case was exercised');
  if (process.env.FSTART_REQUIRE_DONOR_CASE === '1') assert(comparedDonor, 'MJ11 donor-backed comparison did not run');
  if (process.env.FSTART_REQUIRE_INPUT_CASE === '1') assert(suppliedInput, 'named input case did not run');
  if (process.env.FSTART_REQUIRE_INTEL_CASE === '1') assert(comparedIntel, 'X201 full-ROM case did not run');
  if (process.env.FSTART_REQUIRE_BANKED_CASE === '1') {
    assert(slotCases.some(test => test.name === 'qemu-aarch64/uefi' && test.passed.length === 2),
      'missing AArch64 factory-only Web/CLI case');
  }
  if (requiredSupport) {
    const viable = slotCases.find(test => test.support === requiredSupport && test.passed.length === 2
      && (requiredSupport !== 'confirm-only' || test.donorBacked));
    assert(viable, `no ${requiredSupport} bundle passed signed RO/A and RO/A/B Web/CLI parity`);
    console.log(`Required ${requiredSupport} case: ${viable.name}`);
  }
  const slots = slotCases.flatMap(test => test.passed.map(layout => `${test.name} ${layout}`));
  console.log(`Validated ${catalog.builds.length} bundles; ${compared} base native/WASM parity cases passed`);
  if (slotCases.length) console.log(`Signed slot parity: ${slots.length ? slots.join(', ') : 'no fitting slot layouts'}`);
} finally { fs.rmSync(temporary, { recursive: true, force: true }); }

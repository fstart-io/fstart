// Assemble the same linked binaries as signed factory images and updates.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';

export function testSlotLayouts({ assembler, build, key, temporary, native, archive, keyPath, settings, inputArgs = [] }) {
  const name = `${build.board}/${build.payload}`;
  const { support, fieldUpdate, factoryCapsule, updateCapsule } = JSON.parse(assembler.slotSupport());
  const layouts = ['ro-a', 'ro-a-b'];
  const offered = assembler.layouts();
  const passed = [];
  const capsule = factoryCapsule && updateCapsule;
  const applySettings = enabled => {
    for (const [option, value] of settings) assembler.setSetting(option, enabled ? value : '');
  };
  applySettings(true);
  const fit = offered.some(layout => layouts.includes(layout)) ? JSON.parse(assembler.factoryFit('1', '0', key)) : null;

  function rejectUpdate(layout, deployed, requestCapsule, reason) {
    assembler.setRelease('2', '0', requestCapsule, fs.readFileSync(deployed));
    assert.throws(() => assembler.assemble(key), reason);
    const dest = fs.mkdtempSync(path.join(temporary, 'reject-'));
    assert.throws(() => execFileSync(native, ['compose-bundle', '--bundle', archive, '--out', dest,
      '--layout', layout, '--signing-key', keyPath, '--fw-version', '2', '--deployed', deployed,
      ...requestCapsule ? ['--capsule'] : [], ...inputArgs], { stdio: 'pipe' }),
      error => reason.test(String(error.stderr)));
    assert.deepEqual(fs.readdirSync(dest), []);
  }

  function release(layout, version, deployed) {
    const dest = fs.mkdtempSync(path.join(temporary, 'release-'));
    assembler.setLayout(layout);
    assembler.setRelease(version, '0', capsule, deployed && fs.readFileSync(deployed));
    const web = assembler.assemble(key);
    const args = ['compose-bundle', '--bundle', archive, '--out', dest, '--layout', layout,
      '--signing-key', keyPath, '--fw-version', version, `--capsule=${capsule}`, ...inputArgs];
    if (deployed) args.push('--deployed', deployed);
    else for (const [option, value] of settings) args.push('--setting', `${option}=${value}`);
    execFileSync(native, args, { stdio: 'inherit' });
    assert.deepEqual(fs.readdirSync(dest).sort(), [...web.keys()].sort(), `${name} ${layout}`);
    for (const [file, bytes] of web) {
      assert.ok(Buffer.from(bytes).equals(fs.readFileSync(path.join(dest, file))), `${name} ${layout}: ${file}`);
    }
    return { dest, web };
  }

  for (const layout of layouts) {
    const label = `${name} ${layout}`;
    if (!offered.includes(layout)) {
      if (fit) assert.equal(fit[layout].status, 'unavailable', label);
      console.log(`${label}: layout unavailable in linked bundle`);
      continue;
    }
    const { status, required, available, reason } = fit[layout];
    if (status === 'too-small') {
      assert(required > available && available > 0, label);
      assembler.setLayout(layout);
      assembler.setRelease('1', '0', false, undefined);
      assert.throws(() => assembler.assemble(key), error =>
        error.message.includes(String(required)) && error.message.includes(String(available)), label);
      console.log(`${label}: ${required - available} bytes short (${required} required, ${available} available)`);
      continue;
    }
    if (status === 'unmeasured') {
      // A failure before a signed FFS exists is not evidence that it is too
      // large. Keep the plain parity smoke case, without counting slot coverage.
      console.log(`${label}: fit unmeasured (${reason})`);
      continue;
    }
    assert.equal(status, 'fits', label);
    assert(required > 0 && required <= available, label);
    const factory = release(layout, '1');
    assert.equal(factory.web.get(`${build.board}.ffs`).length, required, `${label}: measured factory size`);
    const report = JSON.parse(Buffer.from(factory.web.get('assembly-report.json')));
    assert.deepEqual(Object.keys(report.slot_layout), [layout === 'ro-a' ? 'RoA' : 'RoAB'], `${label}: factory placement`);
    const deployment = path.join(factory.dest, `${build.board}.deployment.json`);
    assert(factory.web.has(path.basename(deployment)), `${label}: signed deployment record`);
    // Settings seed only a factory image. Keep the donor and named inputs.
    applySettings(false);
    const raw = `${build.board}.update.bin`;
    const cap = `${build.board}.cap`;
    if (!fieldUpdate) {
      assert.equal(support, 'factory-only');
      assert(!factory.web.has(raw) && !factory.web.has(cap), label);
      rejectUpdate(layout, deployment, false, /cannot try and confirm an update/);
      applySettings(true);
      passed.push(layout);
      console.log(`${label}: signed factory matches, field update rejected`);
      continue;
    }
    if (!updateCapsule) rejectUpdate(layout, deployment, true, /no capsule installer/);
    const update = release(layout, '2', deployment);
    const rawLen = update.web.get(raw).length;
    const dualRmapLen = available * 2 + 'SLOT_A\nSLOT_B\n'.length + 4;
    assert(
      rawLen === available || (layout === 'ro-a-b' && rawLen === dualRmapLen),
      `${label}: unexpected update size ${rawLen} (slot ${available})`
    );
    assert.deepEqual([...update.web.keys()].sort(), ['assembly-report.json', raw, ...(capsule ? [cap] : [])].sort(), label);
    if (support === 'emulated' && layout === 'ro-a-b') {
      // Omitting --capsule must neither publish a capsule nor leave one
      // from another version beside the new raw update.
      const args = ['compose-bundle', '--bundle', archive, '--layout', layout, '--signing-key', keyPath,
        '--deployed', deployment, '--fw-version', '3', '--out'];
      assert.throws(() => execFileSync(native, [...args, update.dest], { stdio: 'pipe' }),
        error => /output directory must be empty/.test(String(error.stderr)));
      assert(Buffer.from(update.web.get(raw)).equals(fs.readFileSync(path.join(update.dest, raw))));
      const fresh = fs.mkdtempSync(path.join(temporary, 'raw-'));
      execFileSync(native, [...args, fresh], { stdio: 'inherit' });
      assert.deepEqual(fs.readdirSync(fresh).sort(), ['assembly-report.json', raw]);
      const rom = release(layout, '2', path.join(factory.dest, `${build.board}.rom`));
      for (const file of [raw, cap]) assert.deepEqual(rom.web.get(file), update.web.get(file), file);
      assembler.setLayout('ro-a');
      assert.throws(() => assembler.assemble(key), /installed RO key, family or layout mismatch/);
      assembler.setRelease('2', '0', capsule, fs.readFileSync(deployment));
      assert.throws(() => assembler.assemble(key), /deployment mismatch/);
    }
    applySettings(true);
    passed.push(layout);
    console.log(`${label}: signed factory and ${capsule ? 'raw + capsule' : 'raw'} update match (${support})`);
  }
  return { name, support, donorBacked: build.donor_required, passed };
}

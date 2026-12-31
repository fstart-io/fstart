// Runs the WASM assembler off the UI thread. Each opened bundle is held under
// the token the page gave it; requests name the token, so a late request or a
// late open can never act on a bundle the page has moved away from. The page
// closes bundles it no longer shows.
import init, { ImageAssembler, bundleFormatVersion } from "./pkg/fstart_image_web.js";

const ready = init();
const bundles = new Map();

const operations = {
  async version() {
    return { result: bundleFormatVersion() };
  },
  async open({ bundle, token }) {
    const assembler = new ImageAssembler(bundle);
    let manifest;
    try {
      manifest = JSON.parse(assembler.manifest());
      manifest.layouts = assembler.layouts();
      manifest.slotSupport = JSON.parse(assembler.slotSupport());
    } catch (error) {
      assembler.free();
      throw error;
    }
    bundles.set(token, assembler);
    return { manifest };
  },
  // Frees the named bundles.
  async close({ tokens }) {
    for (const token of tokens) {
      bundles.get(token)?.free();
      bundles.delete(token);
    }
    return {};
  },
  async binary({ token, path }) {
    const bytes = opened(token).binary(path);
    return { result: bytes, transfer: [bytes.buffer] };
  },
  async checkInput({ token, name, bytes }) {
    opened(token).checkInput(name, bytes);
    return {};
  },
  async inspectIntelFlash({ token, bytes }) {
    return { result: opened(token).inspectIntelFlash(bytes) };
  },
  async factoryFit(args) {
    const bundle = configured(args);
    return { result: JSON.parse(bundle.factoryFit(args.firmware, args.security, args.key ?? undefined)) };
  },
  async assemble(args) {
    const bundle = configured(args);
    if (args.layout) bundle.setLayout(args.layout);
    if (args.release) {
      const { firmware, security, capsule, deployed } = args.release;
      bundle.setRelease(firmware, security, capsule, deployed ?? undefined);
    }
    const outputs = [...bundle.assemble(args.key ?? undefined)];
    return { result: outputs, transfer: outputs.map(([, bytes]) => bytes.buffer) };
  },
};

// Each request names everything the image takes. Removed files and settings
// set back to the board's value must not linger from the last request.
function configured({ token, donor, intelFlash, inputs, settings, secureBoot }) {
  const bundle = opened(token);
  bundle.clear();
  if (donor) bundle.setDonor(donor);
  if (intelFlash) bundle.setIntelFlash(intelFlash);
  for (const [name, bytes] of Object.entries(inputs)) bundle.setInput(name, bytes);
  for (const [option, value] of Object.entries(settings)) bundle.setSetting(option, value);
  if (secureBoot) {
    const { enforce, pk, kek, db, dbx } = secureBoot;
    bundle.setSecureBoot(enforce, pk ?? undefined, kek, db, dbx);
  }
  return bundle;
}

function opened(token) {
  const assembler = bundles.get(token);
  if (!assembler) throw new Error("The selected build changed; try again");
  return assembler;
}

self.onmessage = async ({ data: { id, op, args } }) => {
  try {
    await ready;
    const { result, transfer = [], ...rest } = await operations[op](args);
    self.postMessage({ id, ok: true, result: result ?? rest }, transfer);
  } catch (error) {
    self.postMessage({ id, ok: false, error: String(error?.message ?? error) });
  }
};

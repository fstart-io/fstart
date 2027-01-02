//! WASM bindings over `Bundle` for the web UI (`www/`) and other browser callers.
use fstart_image_build::bundle::{Bundle, Supplied};
use fstart_image_build::image_steps::{ImageMode, Release};
use fstart_image_build::options::Settings;
use fstart_image_build::secure_boot::{Keys, SecureBoot};
use fstart_image_build::slots::SlotLayoutKind;
use std::collections::BTreeMap;
use wasm_bindgen::prelude::*;

/// The bundle and catalog format version this WASM assembler accepts.
#[wasm_bindgen(js_name = bundleFormatVersion)]
pub fn bundle_format_version() -> u32 {
    fstart_image_build::bundle::VERSION
}

#[wasm_bindgen]
pub struct ImageAssembler {
    bundle: Bundle,
    inputs: BTreeMap<String, Vec<u8>>,
    donor: Option<Vec<u8>>,
    intel_flash: Option<Vec<u8>>,
    layout: Option<SlotLayoutKind>,
    mode: ImageMode,
    settings: BTreeMap<String, String>,
    secure_boot: Option<SecureBoot>,
}

#[wasm_bindgen]
impl ImageAssembler {
    #[wasm_bindgen(constructor)]
    pub fn new(compressed_bundle: &[u8]) -> Result<ImageAssembler, JsValue> {
        Ok(Self {
            bundle: Bundle::decode(compressed_bundle).map_err(error)?,
            inputs: BTreeMap::new(),
            donor: None,
            intel_flash: None,
            layout: None,
            mode: ImageMode::Factory(None),
            settings: BTreeMap::new(),
            secure_boot: None,
        })
    }

    /// JSON manifest, including required inputs, stage binaries and hashes.
    pub fn manifest(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.bundle.manifest).map_err(error)
    }

    /// Layouts available for this bundle's binaries, before the final size check.
    pub fn layouts(&self) -> Vec<String> {
        self.bundle
            .layouts()
            .into_iter()
            .map(|layout| layout.name().to_owned())
            .collect()
    }

    /// Runtime protection capability, independent of placement and fit.
    #[wasm_bindgen(js_name = slotSupport)]
    pub fn slot_support(&self) -> Result<String, JsValue> {
        let plan = &self.bundle.manifest.plan;
        let support = plan.slot_support();
        serde_json::to_string(&serde_json::json!({
            "support": support,
            "fieldUpdate": support.can_update(),
            "factoryCapsule": support.offers_capsule(Some(&plan.payload)),
            "updateCapsule": support.offers_capsule(None),
        }))
        .map_err(error)
    }

    /// Check real factory assembly with the configured files and release
    /// numbers. No capsule or downloadable image is returned.
    #[wasm_bindgen(js_name = factoryFit)]
    pub fn factory_fit(
        &self,
        firmware: &str,
        security: &str,
        signing_key: Option<Vec<u8>>,
    ) -> Result<String, JsValue> {
        let release = release(firmware, security, false)?;
        let fit = self
            .bundle
            .factory_fit(&self.supplied(signing_key.as_deref()), release);
        serde_json::to_string(&fit).map_err(error)
    }

    #[wasm_bindgen(js_name = setLayout)]
    pub fn set_layout(&mut self, layout: &str) -> Result<(), JsValue> {
        self.layout = Some(
            self.bundle
                .layouts()
                .into_iter()
                .find(|kind| kind.name() == layout)
                .ok_or_else(|| error(format!("unsupported layout {layout}")))?,
        );
        Ok(())
    }

    /// Parse decimal strings in Rust: a JS Number cannot represent every u64
    /// rollback floor, and wasm integer arguments would wrap on overflow.
    #[wasm_bindgen(js_name = setRelease)]
    pub fn set_release(
        &mut self,
        firmware: &str,
        security: &str,
        capsule: bool,
        deployed: Option<Vec<u8>>,
    ) -> Result<(), JsValue> {
        let release = release(firmware, security, capsule)?;
        self.mode = match deployed {
            Some(installed) => ImageMode::Update { installed, release },
            None => ImageMode::Factory(Some(release)),
        };
        Ok(())
    }

    /// JSON of the options the build offers (`fbuild options`): their
    /// keys, forms, legal values and the board's values, and the store.
    pub fn options(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.bundle.manifest.plan.options).map_err(error)
    }

    /// Start the image's settings store with `key` = `value` (a number,
    /// `true`/`false` or a choice's label), as `fbuild assemble --setting`
    /// does; an empty `value` clears it.
    #[wasm_bindgen(js_name = setSetting)]
    pub fn set_setting(&mut self, key: String, value: String) -> Result<(), JsValue> {
        if value.is_empty() {
            self.settings.remove(&key);
            return Ok(());
        }
        let options = &self.bundle.manifest.plan.options;
        let setting = Settings {
            options: vec![(key.clone(), value.clone())],
            secure_boot: None,
        };
        options.seed(&setting).map_err(error)?;
        self.settings.insert(key, value);
        Ok(())
    }

    /// Start the image with Secure Boot `enforce`d or not. Without a `pk` it
    /// holds CrabEFI's default keys; with one, the given databases: each an
    /// array of files (a DER or PEM certificate, a signature list or a
    /// signed one). As `fbuild assemble --secure-boot` does.
    #[wasm_bindgen(js_name = setSecureBoot)]
    pub fn set_secure_boot(
        &mut self,
        enforce: bool,
        pk: Option<Vec<u8>>,
        kek: js_sys::Array,
        db: js_sys::Array,
        dbx: js_sys::Array,
    ) -> Result<(), JsValue> {
        let files = |array: js_sys::Array| -> Vec<Vec<u8>> {
            (array.iter())
                .map(|file| js_sys::Uint8Array::new(&file).to_vec())
                .collect()
        };
        let secure_boot = SecureBoot {
            enforce,
            keys: pk.map(|pk| Keys {
                pk,
                kek: files(kek),
                db: files(db),
                dbx: files(dbx),
            }),
        };
        let setting = Settings {
            options: Vec::new(),
            secure_boot: Some(secure_boot.clone()),
        };
        self.bundle
            .manifest
            .plan
            .options
            .seed(&setting)
            .map_err(error)?;
        self.secure_boot = Some(secure_boot);
        Ok(())
    }

    /// Forget the donor, inputs and settings, so the next assembly takes
    /// only what is set after this.
    pub fn clear(&mut self) {
        self.inputs.clear();
        self.donor = None;
        self.intel_flash = None;
        self.layout = None;
        self.mode = ImageMode::Factory(None);
        self.settings.clear();
        self.secure_boot = None;
    }

    #[wasm_bindgen(js_name = setDonor)]
    pub fn set_donor(&mut self, bytes: &[u8]) -> Result<(), JsValue> {
        self.donor = Some(self.bundle.donor(bytes).map_err(error)?);
        Ok(())
    }

    #[wasm_bindgen(js_name = inspectIntelFlash)]
    pub fn inspect_intel_flash(&self, bytes: &[u8]) -> Result<String, JsValue> {
        let regions = self.bundle.inspect_intel_flash(bytes).map_err(error)?;
        serde_json::to_string(&regions).map_err(error)
    }

    #[wasm_bindgen(js_name = setIntelFlash)]
    pub fn set_intel_flash(&mut self, bytes: Vec<u8>) {
        self.intel_flash = Some(bytes);
    }

    #[wasm_bindgen(js_name = checkInput)]
    pub fn check_input(&self, name: &str, bytes: &[u8]) -> Result<(), JsValue> {
        let manifest = &self.bundle.manifest;
        let input = (manifest.inputs.iter())
            .find(|input| input.name == name)
            .ok_or_else(|| error(format!("unknown input {name}")))?;
        manifest.plan.check_input(input, bytes).map_err(error)
    }

    #[wasm_bindgen(js_name = setInput)]
    pub fn set_input(&mut self, name: String, bytes: &[u8]) -> Result<(), JsValue> {
        self.check_input(&name, bytes)?;
        self.inputs.insert(name, bytes.to_vec());
        Ok(())
    }

    /// Read a compiled binary using its logical path from the manifest.
    pub fn binary(&self, path: &str) -> Result<Vec<u8>, JsValue> {
        use fstart_image_build::files::Files;
        self.bundle
            .files
            .read(std::path::Path::new(path))
            .map_err(error)
    }

    /// Returns Map<filename, Uint8Array>. With no key, browser Web Crypto
    /// supplies randomness for a fresh ephemeral P-384 key.
    pub fn assemble(&self, signing_key: Option<Vec<u8>>) -> Result<js_sys::Map, JsValue> {
        let outputs = self
            .bundle
            .assemble(&self.supplied(signing_key.as_deref()))
            .map_err(error)?;
        let map = js_sys::Map::new();
        for (name, bytes) in outputs {
            map.set(
                &JsValue::from_str(&name),
                &js_sys::Uint8Array::from(bytes.as_slice()),
            );
        }
        Ok(map)
    }
}

impl ImageAssembler {
    fn supplied<'a>(&'a self, signing_key: Option<&'a [u8]>) -> Supplied<'a> {
        Supplied {
            donor: self.donor.as_deref(),
            intel_flash: self.intel_flash.as_deref(),
            inputs: self.inputs.clone(),
            signing_key,
            layout: self.layout,
            mode: &self.mode,
            settings: Settings {
                options: self.settings.clone().into_iter().collect(),
                secure_boot: self.secure_boot.clone(),
            },
        }
    }
}

fn release(firmware: &str, security: &str, capsule: bool) -> Result<Release, JsValue> {
    Ok(Release {
        firmware: firmware
            .parse()
            .map_err(|_| error("firmware version must be a positive 32-bit integer"))?,
        security: security
            .parse()
            .map_err(|_| error("security version must be an unsigned 64-bit integer"))?,
        capsule,
    })
}

fn error(error: impl std::fmt::Display) -> JsValue {
    js_sys::Error::new(&error.to_string()).into()
}

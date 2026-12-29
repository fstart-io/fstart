//! U-Boot Flattened Image Tree (FIT) parser.

use fstart_fdt::{FdtError, FdtNode, FdtView};

use heapless::String as HString;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitError {
    TooShort,
    BadMagic,
    InvalidFdt,
    NoImagesNode,
    NoConfigurationsNode,
    ConfigNotFound,
    MissingProperty,
    PropertyDecode,
    DataOutOfBounds,
    HashMismatch,
    UnsupportedHashAlgo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitImageType {
    Kernel,
    KernelNoload,
    Ramdisk,
    FlatDt,
    Firmware,
    Standalone,
    Script,
    Tee,
    Fpga,
    Unknown,
}

impl FitImageType {
    fn from_str(s: &str) -> Self {
        match s {
            "kernel" => Self::Kernel,
            "kernel_noload" => Self::KernelNoload,
            "ramdisk" => Self::Ramdisk,
            "flat_dt" => Self::FlatDt,
            "firmware" => Self::Firmware,
            "standalone" => Self::Standalone,
            "script" => Self::Script,
            "tee" => Self::Tee,
            "fpga" => Self::Fpga,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitCompression {
    None,
    Gzip,
    Bzip2,
    Lzma,
    Lzo,
    Lz4,
    Zstd,
    Unknown,
}

impl FitCompression {
    fn from_str(s: &str) -> Self {
        match s {
            "none" => Self::None,
            "gzip" => Self::Gzip,
            "bzip2" => Self::Bzip2,
            "lzma" => Self::Lzma,
            "lzo" => Self::Lzo,
            "lz4" => Self::Lz4,
            "zstd" => Self::Zstd,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitArch {
    Arm,
    Arm64,
    Riscv,
    X86,
    X86_64,
    Unknown,
}

impl FitArch {
    fn from_str(s: &str) -> Self {
        match s {
            "arm" => Self::Arm,
            "arm64" => Self::Arm64,
            "riscv" => Self::Riscv,
            "x86" => Self::X86,
            "x86_64" => Self::X86_64,
            _ => Self::Unknown,
        }
    }
}

pub struct FitImage<'a> {
    fdt: FdtView<'a>,
    blob: &'a [u8],
}

impl<'a> FitImage<'a> {
    pub fn parse(blob: &'a [u8]) -> Result<Self, FitError> {
        let fdt = FdtView::new(blob).map_err(|err| match err {
            FdtError::TooShort => FitError::TooShort,
            FdtError::BadMagic => FitError::BadMagic,
            FdtError::StructureCorrupt | FdtError::InvalidReg => FitError::InvalidFdt,
        })?;

        if fdt.node("/images").is_none() {
            return Err(FitError::NoImagesNode);
        }

        Ok(Self { fdt, blob })
    }

    pub fn description(&self) -> Option<&'a str> {
        self.fdt
            .root()
            .property("description")
            .and_then(|p| p.as_str())
    }

    pub fn address_cells(&self) -> u32 {
        self.fdt
            .root()
            .property("#address-cells")
            .and_then(|p| p.as_u32())
            .unwrap_or(1)
    }

    pub fn fdt_size(&self) -> usize {
        self.fdt.total_size()
    }

    pub fn images(&self) -> impl Iterator<Item = FitImageNode<'a>> + '_ {
        let fdt_size = self.fdt.total_size();
        self.fdt
            .node("/images")
            .into_iter()
            .flat_map(|n| n.children())
            .map(move |node| FitImageNode {
                node,
                blob: self.blob,
                fdt_size,
            })
    }

    pub fn image(&self, name: &str) -> Option<FitImageNode<'a>> {
        self.images().find(|img| img.name() == name)
    }

    pub fn configurations(&self) -> impl Iterator<Item = FitConfig<'a>> {
        self.fdt
            .node("/configurations")
            .into_iter()
            .flat_map(|n| n.children())
            .map(|node| FitConfig { node })
    }

    pub fn default_config_name(&self) -> Option<&'a str> {
        self.fdt
            .node("/configurations")
            .and_then(|n| n.property("default"))
            .and_then(|p| p.as_str())
    }

    pub fn default_config(&self) -> Option<FitConfig<'a>> {
        let name = self.default_config_name()?;
        self.config(name)
    }

    pub fn config(&self, name: &str) -> Option<FitConfig<'a>> {
        self.configurations().find(|c| c.name() == name)
    }

    pub fn resolve_config(&self, name: Option<&str>) -> Result<FitConfig<'a>, FitError> {
        match name {
            Some(n) => self.config(n).ok_or(FitError::ConfigNotFound),
            None => self.default_config().ok_or(FitError::ConfigNotFound),
        }
    }

    pub fn resolve_boot_images(
        &self,
        config_name: Option<&str>,
    ) -> Result<ResolvedBootImages<'a>, FitError> {
        let config = self.resolve_config(config_name)?;

        let kernel_name = config.kernel().ok_or(FitError::MissingProperty)?;
        let kernel = self.image(kernel_name).ok_or(FitError::ConfigNotFound)?;

        let ramdisk = config.ramdisk().and_then(|name| self.image(name));

        let fdt = config.fdt_name().and_then(|name| self.image(name));

        let firmware = config.firmware().and_then(|name| self.image(name));

        Ok(ResolvedBootImages {
            config,
            kernel,
            ramdisk,
            fdt,
            firmware,
        })
    }
}

pub struct ResolvedBootImages<'a> {
    pub config: FitConfig<'a>,
    pub kernel: FitImageNode<'a>,
    pub ramdisk: Option<FitImageNode<'a>>,
    pub fdt: Option<FitImageNode<'a>>,
    pub firmware: Option<FitImageNode<'a>>,
}

pub struct FitImageNode<'a> {
    node: FdtNode<'a>,
    blob: &'a [u8],
    fdt_size: usize,
}

impl<'a> FitImageNode<'a> {
    pub fn name(&self) -> &'a str {
        self.node.name()
    }

    pub fn description(&self) -> Option<&'a str> {
        self.node.property("description").and_then(|p| p.as_str())
    }

    pub fn image_type(&self) -> FitImageType {
        self.node
            .property("type")
            .and_then(|p| p.as_str())
            .map(FitImageType::from_str)
            .unwrap_or(FitImageType::Unknown)
    }

    pub fn compression(&self) -> FitCompression {
        self.node
            .property("compression")
            .and_then(|p| p.as_str())
            .map(FitCompression::from_str)
            .unwrap_or(FitCompression::None)
    }

    pub fn arch(&self) -> FitArch {
        self.node
            .property("arch")
            .and_then(|p| p.as_str())
            .map(FitArch::from_str)
            .unwrap_or(FitArch::Unknown)
    }

    pub fn os_type(&self) -> Option<&'a str> {
        self.node.property("os").and_then(|p| p.as_str())
    }

    pub fn load_addr(&self) -> Option<u64> {
        let prop = self.node.property("load")?;
        prop.as_u32().map(u64::from).or_else(|| prop.as_u64())
    }

    pub fn entry_addr(&self) -> Option<u64> {
        let prop = self.node.property("entry")?;
        prop.as_u32().map(u64::from).or_else(|| prop.as_u64())
    }

    pub fn data(&self) -> Result<&'a [u8], FitError> {
        if let Some(prop) = self.node.property("data") {
            return Ok(prop.value());
        }

        let data_size = self
            .node
            .property("data-size")
            .and_then(|p| p.as_u32())
            .ok_or(FitError::MissingProperty)? as usize;

        if let Some(pos_prop) = self.node.property("data-position") {
            let offset = pos_prop.as_u32().ok_or(FitError::PropertyDecode)? as usize;
            let end = offset
                .checked_add(data_size)
                .ok_or(FitError::DataOutOfBounds)?;
            if end > self.blob.len() {
                return Err(FitError::DataOutOfBounds);
            }
            return Ok(&self.blob[offset..end]);
        }

        if let Some(off_prop) = self.node.property("data-offset") {
            let rel_offset = off_prop.as_u32().ok_or(FitError::PropertyDecode)? as usize;
            // Relative to 4-byte aligned fdt_totalsize per U-Boot FIT spec.
            let base = (self.fdt_size + 3) & !3;
            let offset = base
                .checked_add(rel_offset)
                .ok_or(FitError::DataOutOfBounds)?;
            let end = offset
                .checked_add(data_size)
                .ok_or(FitError::DataOutOfBounds)?;
            if end > self.blob.len() {
                return Err(FitError::DataOutOfBounds);
            }
            return Ok(&self.blob[offset..end]);
        }

        Err(FitError::MissingProperty)
    }

    pub fn hashes(&self) -> impl Iterator<Item = FitHash<'a>> {
        self.node
            .children()
            .filter(|c| c.name().starts_with("hash"))
            .map(|node| FitHash { node })
    }

    pub fn verify_hashes(&self) -> Result<(), FitError> {
        let data = self.data()?;
        for hash in self.hashes() {
            hash.verify(data)?;
        }
        Ok(())
    }

    pub fn data_size(&self) -> Option<usize> {
        if let Some(prop) = self.node.property("data") {
            return Some(prop.value().len());
        }
        self.node
            .property("data-size")
            .and_then(|p| p.as_u32())
            .map(|s| s as usize)
    }
}

pub struct FitConfig<'a> {
    node: FdtNode<'a>,
}

impl<'a> FitConfig<'a> {
    pub fn name(&self) -> &'a str {
        self.node.name()
    }

    pub fn description(&self) -> Option<&'a str> {
        self.node.property("description").and_then(|p| p.as_str())
    }

    pub fn kernel(&self) -> Option<&'a str> {
        self.node.property("kernel").and_then(|p| p.as_str())
    }

    pub fn ramdisk(&self) -> Option<&'a str> {
        self.node.property("ramdisk").and_then(|p| p.as_str())
    }

    pub fn fdt_name(&self) -> Option<&'a str> {
        self.node.property("fdt").and_then(|p| p.as_str())
    }

    pub fn firmware(&self) -> Option<&'a str> {
        self.node.property("firmware").and_then(|p| p.as_str())
    }

    pub fn loadables(&self) -> impl Iterator<Item = &'a str> {
        self.node
            .property("loadables")
            .into_iter()
            .flat_map(|p| p.as_str_list())
    }

    pub fn compatible(&self) -> Option<&'a str> {
        self.node
            .property("compatible")
            .and_then(|p| p.as_str_list().next())
    }
}

pub struct FitHash<'a> {
    node: FdtNode<'a>,
}

type AlgoName = HString<32>;

impl<'a> FitHash<'a> {
    pub fn algo(&self) -> Option<&'a str> {
        self.node.property("algo").and_then(|p| p.as_str())
    }

    pub fn value(&self) -> Option<&'a [u8]> {
        self.node.property("value").map(|p| p.value())
    }

    pub fn verify(&self, data: &[u8]) -> Result<(), FitError> {
        let algo = self.algo().ok_or(FitError::MissingProperty)?;
        let expected = self.value().ok_or(FitError::MissingProperty)?;

        let mut algo_name = AlgoName::new();
        for c in algo.chars().take(32) {
            let _ = algo_name.push(c);
        }

        match algo_name.as_str() {
            "sha256" => verify_sha256(data, expected),
            _ => Err(FitError::UnsupportedHashAlgo),
        }
    }
}

#[cfg(feature = "sha2-digest")]
fn verify_sha256(data: &[u8], expected: &[u8]) -> Result<(), FitError> {
    if expected.len() != 32 {
        return Err(FitError::HashMismatch);
    }

    let computed = fstart_crypto::hash_sha256(data);
    if computed[..] == *expected {
        Ok(())
    } else {
        Err(FitError::HashMismatch)
    }
}

#[cfg(not(feature = "sha2-digest"))]
fn verify_sha256(_data: &[u8], _expected: &[u8]) -> Result<(), FitError> {
    Err(FitError::UnsupportedHashAlgo)
}

#[cfg(test)]
mod tests {
    extern crate alloc;

    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    /// Real `mkimage`-generated FIT with embedded image data.
    const EMBEDDED_FIT: &[u8] = include_bytes!("../../tests/fixtures/embedded.itb");
    /// Real `mkimage -E`-generated FIT with external image data (`data-offset`).
    const EXTERNAL_FIT: &[u8] = include_bytes!("../../tests/fixtures/external.itb");

    #[test]
    fn test_parse_fit() {
        let fit = FitImage::parse(EMBEDDED_FIT).expect("should parse embedded FIT");
        assert_eq!(fit.description(), Some("Test FIT image"));
        assert_eq!(fit.address_cells(), 1);
    }

    #[test]
    fn test_image_enumeration() {
        let fit = FitImage::parse(EMBEDDED_FIT).unwrap();

        let images: Vec<_> = fit.images().collect();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].name(), "kernel");
        assert_eq!(images[1].name(), "ramdisk");
    }

    #[test]
    fn test_image_metadata() {
        let fit = FitImage::parse(EMBEDDED_FIT).unwrap();

        let kernel = fit.image("kernel").expect("kernel should exist");
        assert_eq!(kernel.image_type(), FitImageType::Kernel);
        assert_eq!(kernel.arch(), FitArch::Riscv);
        assert_eq!(kernel.os_type(), Some("linux"));
        assert_eq!(kernel.compression(), FitCompression::None);
        assert_eq!(kernel.load_addr(), Some(0x8020_0000));
        assert_eq!(kernel.entry_addr(), Some(0x8020_0000));
    }

    #[test]
    fn test_embedded_and_external_data() {
        for blob in [EMBEDDED_FIT, EXTERNAL_FIT] {
            let fit = FitImage::parse(blob).unwrap();
            let kernel = fit.image("kernel").unwrap();
            let data = kernel.data().expect("should decode image data");
            assert_eq!(data.len(), 16);
            assert_eq!(&data[0..4], &[0xDE, 0xAD, 0xBE, 0xEF]);
            assert_eq!(kernel.data_size(), Some(16));

            let ramdisk = fit.image("ramdisk").unwrap();
            assert_eq!(ramdisk.data().unwrap(), &[0xAA; 32]);
            assert_eq!(ramdisk.data_size(), Some(32));

            let hashes: Vec<_> = kernel.hashes().collect();
            assert_eq!(hashes.len(), 1);
            assert_eq!(hashes[0].algo(), Some("sha256"));
            assert_eq!(hashes[0].value().map(<[u8]>::len), Some(32));
        }
    }

    #[test]
    fn test_configuration_resolution() {
        let fit = FitImage::parse(EMBEDDED_FIT).unwrap();

        assert_eq!(fit.default_config_name(), Some("conf-1"));

        let config = fit.default_config().expect("should have default config");
        assert_eq!(config.name(), "conf-1");
        assert_eq!(config.kernel(), Some("kernel"));
        assert_eq!(config.ramdisk(), Some("ramdisk"));
        assert_eq!(config.fdt_name(), None);
        assert_eq!(config.compatible(), Some("fstart,test-board"));
        let loadables: Vec<_> = config.loadables().collect();
        assert_eq!(loadables, vec!["ramdisk", "kernel"]);
    }

    #[test]
    fn test_resolve_boot_images() {
        let fit = FitImage::parse(EMBEDDED_FIT).unwrap();

        let boot = fit.resolve_boot_images(None).expect("should resolve");
        assert_eq!(boot.kernel.name(), "kernel");
        assert!(boot.ramdisk.is_some());
        assert_eq!(boot.ramdisk.unwrap().name(), "ramdisk");
        assert!(boot.fdt.is_none());
        assert!(boot.firmware.is_none());
    }

    #[test]
    fn test_named_config() {
        let fit = FitImage::parse(EMBEDDED_FIT).unwrap();

        let config = fit
            .resolve_config(Some("conf-1"))
            .expect("should find conf-1");
        assert_eq!(config.kernel(), Some("kernel"));

        let err = fit.resolve_config(Some("nonexistent"));
        assert!(matches!(err, Err(FitError::ConfigNotFound)));
    }

    #[test]
    fn test_invalid_magic() {
        let blob = vec![0x00; 64];
        assert!(matches!(FitImage::parse(&blob), Err(FitError::BadMagic)));
    }

    #[test]
    fn test_too_short() {
        let blob = vec![0xd0, 0x0d, 0xfe, 0xed]; // magic only, no totalsize
        assert!(matches!(FitImage::parse(&blob), Err(FitError::TooShort)));
    }
}

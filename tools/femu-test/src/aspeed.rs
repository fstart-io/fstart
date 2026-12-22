use crate::{
    Result,
    distribution::Input,
    runner::{Case, require},
};

pub fn mj11(case: &Case) -> Result {
    let elf = case.asset("bmc")?;
    let image = case.compose("gigabyte-mj11-ec1-bmc", Input::Elf(&elf))?;
    let console = case
        .boot("ast2500", &image.path, "MJ11: ELF entered in DRAM")?
        .run()?;
    require(&console, &["dram: trained", "VGA 32 MiB"])
}

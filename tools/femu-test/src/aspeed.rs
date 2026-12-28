use crate::{
    Result,
    distribution::Input,
    runner::{Case, require},
};

pub fn mj11(case: &Case) -> Result {
    let console = boot(case, "gigabyte-mj11-ec1-bmc", "ast2500")?;
    require(&console, &["dram: trained", "VGA 32 MiB"])
}

pub fn kommando(case: &Case) -> Result {
    let console = boot(case, "asus-kommando", "ast2600")?;
    require(&console, &["dual fast read at HCLK/4", "dram: trained"])
}

/// Boot `board` with an ELF payload until that runs; the console output.
fn boot(case: &Case, board: &str, machine: &str) -> Result<String> {
    let elf = case.asset("bmc")?;
    let image = case.compose(board, Input::Elf(&elf))?;
    case.boot(machine, &image.path, "BMC: ELF entered in DRAM")?
        .run()
}

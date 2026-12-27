# Small, independent inputs for the nightly bundle boots. No QEMU guests,
# vendor firmware or target board builds are needed for these probes.
{ pkgs }:
let
  inherit (pkgs) lib;
  rust = pkgs.rust-bin.stable.latest.minimal.override { targets = [ "x86_64-unknown-uefi" ]; };
  llvm = [
    pkgs.llvmPackages.clang-unwrapped
    pkgs.llvmPackages.lld
  ];
  # A 16 MiB disk starting with the real-mode program SOURCE of SIZE bytes.
  bootSector = pkgs.writeShellScript "boot-sector" ''
    set -e
    source=$1 size=$2 out=$3
    shift 3
    clang --target=i386-none-elf -c "$@" "$source" -o sector.o
    ld.lld -m elf_i386 --image-base=0 -Ttext=0x7c00 --oformat binary -o "$out" sector.o
    test "$(stat -c %s "$out")" = "$size"
    truncate -s 16M "$out"
  '';
in
# Build the whole tree locally. CI builds the entries independently so one
# failed probe build does not suppress the other scenarios.
pkgs.linkFarm "femu-assets" {
  intel =
    pkgs.runCommand "femu-intel"
      {
        nativeBuildInputs = llvm ++ [ pkgs.xxd ];
      }
      ''
        mkdir -p $out
        xxd -r -p ${../femu/ddr2.hex} > $out/ddr2.spd
        truncate -s 256 $out/ddr2.spd
        cp ${../../boards/google/slippy/spd/Hynix_HMT425S6AFR6A.spd} $out/ddr3.spd
        for board in x60 x61 x220; do
          ${bootSector} ${../femu/lock.S} 512 $out/$board.img -D''${board^^}
        done
      '';

  bios = pkgs.runCommand "femu-bios.img" { nativeBuildInputs = llvm; } ''
    ${bootSector} ${../femu/bios.S} 1024 $out
  '';

  bmc = pkgs.runCommand "mj11.elf" { nativeBuildInputs = llvm; } ''
    clang --target=armv5te-none-eabi -c ${../femu/mj11.S} -o mj11.o
    ld.lld -m armelf -Ttext=0x81000000 -N mj11.o -o $out
  '';

  uefi = pkgs.stdenvNoCC.mkDerivation {
    name = "femu-variable.img";
    src = lib.fileset.toSource {
      root = ../femu;
      fileset = lib.fileset.unions [
        ../femu/Cargo.lock
        ../femu/Cargo.toml
        ../femu/variable.rs
      ];
    };
    cargoDeps = pkgs.rustPlatform.importCargoLock { lockFile = ../femu/Cargo.lock; };
    nativeBuildInputs = [
      rust
      pkgs.rustPlatform.cargoSetupHook
      pkgs.dosfstools
      pkgs.gptfdisk
      pkgs.mtools
    ];
    buildPhase = ''
      cargo build --frozen --release --target x86_64-unknown-uefi
      truncate -s 64M esp.img
      mkfs.fat -F32 --invariant esp.img
      mmd -i esp.img ::EFI ::EFI/BOOT
      mcopy -i esp.img target/x86_64-unknown-uefi/release/variable.efi ::EFI/BOOT/BOOTX64.EFI
      truncate -s 67M disk.img
      sgdisk --clear --new=1:2048:+64M --typecode=1:ef00 disk.img
      dd if=esp.img of=disk.img bs=1M seek=1 conv=notrunc status=none
    '';
    installPhase = "mv disk.img $out";
    dontFixup = true;
  };
}

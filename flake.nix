{
  description = "fstart firmware framework";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      mkPkgs =
        system:
        import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };
    in
    {
      # What the QEMU boot tests boot besides fstart (ci/boot-assets).
      packages.x86_64-linux = import ./ci/boot-assets { pkgs = mkPkgs "x86_64-linux"; };

      devShells = forAllSystems (
        system:
        let
          pkgs = mkPkgs system;
          toolchain = (builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain;
          # Extend the pinned toolchain with Miri so `cargo fbuild miri` works inside
          # `nix develop` without forcing non-Miri CI jobs to download it.
          rust = (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml).override {
            extensions = toolchain.components ++ [ "miri" ];
          };
          # iasl 20260408 (this nixpkgs pin) disassembles an I2cSerialBusV2
          # followed by a GpioInt as a raw Buffer, which fails the ACPI
          # disassembly tests; 20260930 decodes it.
          acpica-tools = pkgs.acpica-tools.overrideAttrs (
            final: old: {
              version = "20260930";
              src = pkgs.fetchFromGitHub {
                owner = "open-acpica";
                repo = "acpica";
                tag = final.version;
                hash = "sha256-sUSikZrofGXMjiYG/5/bQCbtT9uSvM/0eeawZrLrm5M=";
              };
            }
          );
        in
        {
          default = pkgs.mkShell {
            nativeBuildInputs = [
              rust
              # iasl, for the boards' ACPI tables.
              acpica-tools
              # Every system emulator fbuild runs, and the TPM of the
              # measured-boot tests.
              pkgs.qemu
              pkgs.swtpm
              pkgs.mtools
              pkgs.mdbook
            ];
            # nixpkgs exports 1980-01-01 here for want of a real date, and
            # fbuild would stamp it on an image as its SMBIOS release date.
            shellHook = ''
              unset SOURCE_DATE_EPOCH
            '';
          };

          # What CI's lint job runs.
          lint = pkgs.mkShell {
            nativeBuildInputs = [
              pkgs.actionlint
              pkgs.mdbook
              pkgs.nixfmt
              pkgs.shellcheck
              pkgs.zizmor
            ];
          };
        }
      );
    };
}

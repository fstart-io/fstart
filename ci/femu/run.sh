#!/usr/bin/env bash
# Boot the same bundles we publish. No lab images, private keys or KVM.
# ShellCheck cannot follow the indirect calls in the parallel case list.
# shellcheck disable=SC2329
set -euo pipefail
bundles=$(realpath "${1:?distribution directory}")
bin=$(realpath "${2:?femu target/release directory}")
logs=$(realpath -m "${3:?log directory}")
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$logs"
tar -C "$work" -xzf "$bundles/host-tools-linux-x86_64.tar.gz" fbuild
xxd -r -p ddr2.hex > "$work/ddr2"
truncate -s 256 "$work/ddr2"
ddr2=(--spd "50=$work/ddr2")
spd=../../boards/google/slippy/spd/Hynix_HMT425S6AFR6A.spd
ddr3=(--spd "50=$spd" --spd "51=$spd")
locked='FEMU: BILD=1 SPI_LOCK=1 readback complete'

compose() {
    local build=$1; shift
    "$work/fbuild" compose-bundle --bundle "$bundles/$build.bundle.zip" --out "$work/$build" "$@"
}

boot() {
    local board=$1 image=$2 marker=$3; shift 3
    timeout 6m "$bin/femu" "$image" --machine "$board" --no-trace \
        --max-instructions 1400000000 --expect-serial "$marker" "$@"
}

# Only the training journal and, on UEFI builds, the variable store may change.
check_flash() {
    local original=$1 saved=$2 start=$3 end=$4
    cmp -n "$start" "$original" "$saved"
    cmp -i "$end" "$original" "$saved"
}

lock_disk() {
    local board=$1
    gcc -m32 -c -D"${board^^}" lock.S -o "$work/$board.o"
    ld -m elf_i386 -Ttext 0x7c00 --oformat binary -o "$work/$board.img" "$work/$board.o"
    truncate -s 16M "$work/$board.img"
}

x60() {
    compose lenovo-x60-coreboot
    local rom=$work/lenovo-x60-coreboot/lenovo-x60-2m.pflash
    boot x60 "$rom" 'DRAM init failed'
    # Moving the receive window one clock must move the trained coarse delay.
    local delay value coarse=()
    for delay in 8 12; do
        boot x60 "$rom" 'DRAM ready' "${ddr2[@]}" --x60-preamble "$delay" --snapshot "$work/$delay.tsv"
        grep -Fxq $'hpet+00000010/4\t1' "$work/$delay.tsv"
        value=$(awk '$1=="mchbar+00000114/4" {print $2}' "$work/$delay.tsv")
        coarse+=("$(( (16#$value >> 24) & 15 ))")
    done
    (( coarse[1] == coarse[0] + 1 ))
    lock_disk x60
    boot x60 "$rom" "$locked" "${ddr2[@]}" --disk "$work/x60.img" --save-flash "$work/x60.saved"
    cmp "$rom" "$work/x60.saved"
}

x61() {
    compose lenovo-x61-coreboot
    local padded=$work/lenovo-x61-coreboot/lenovo-x61-4m.pflash
    # No descriptor means no trusted writable extent. Refuse the write, not the boot.
    boot x61 "$padded" SeaBIOS "${ddr2[@]}" --save-flash "$work/refused" 2>&1 | tee "$work/refused.log"
    grep -Fq 'memory cache: commit failed' "$work/refused.log"
    grep -Fq 'S3 withheld' "$work/refused.log"
    cmp "$padded" "$work/refused"
    "$bin/examples/with-ifd" "$padded" 280000 > "$work/x61.rom"
    boot x61 "$work/x61.rom" SeaBIOS "${ddr2[@]}" --save-flash "$work/cold" 2>&1 | tee "$work/cold.log"
    grep -Fq 'training cache miss' "$work/cold.log"
    grep -Fq 'memory cache: committed and verified' "$work/cold.log"
    grep -Fq 'permanent SMI returned on all 2 CPUs' "$work/cold.log"
    check_flash "$work/x61.rom" "$work/cold" $((0x280000)) $((0x2a0000))
    lock_disk x61
    boot x61 "$work/cold" 'readback complete' "${ddr2[@]}" --disk "$work/x61.img" \
        --save-flash "$work/replay" 2>&1 | tee "$work/replay.log"
    grep -Fq 'training cache hit' "$work/replay.log"
    grep -Fq 'memory cache: already current' "$work/replay.log"
    cmp "$work/cold" "$work/replay"
}

x220() {
    compose lenovo-x220-coreboot
    "$bin/examples/with-ifd" "$work/lenovo-x220-coreboot/lenovo-x220-8m.pflash" 500000 > "$work/x220.rom"
    lock_disk x220
    boot x220 "$work/x220.rom" "$locked" "${ddr3[@]}" --disk "$work/x220.img" --save-flash "$work/x220.saved"
    check_flash "$work/x220.rom" "$work/x220.saved" $((0x500000)) $((0x520000))
    if cmp -s "$work/x220.rom" "$work/x220.saved"; then
        echo 'X220 did not save its training data' >&2
        return 1
    fi
    boot x220 "$work/x220.saved" SeaBIOS "${ddr3[@]}" --save-flash "$work/x220.replay"
    cmp "$work/x220.saved" "$work/x220.replay"
}

uefi_disk() {
    cargo +stable build --locked --release --target x86_64-unknown-uefi --target-dir "$work/probe"
    truncate -s 64M "$work/esp"
    mkfs.fat -F32 "$work/esp"
    mmd -i "$work/esp" ::EFI ::EFI/BOOT
    mcopy -i "$work/esp" "$work/probe/x86_64-unknown-uefi/release/variable.efi" ::EFI/BOOT/BOOTX64.EFI
    truncate -s 67M "$work/disk"
    printf 'label: gpt\nstart=2048,size=131072,type=U\n' | sfdisk --quiet "$work/disk"
    dd if="$work/esp" of="$work/disk" bs=1M seek=1 conv=notrunc status=none
}

persist_variable() {
    local machine=$1 rom=$2 start=$3 end=$4; shift 4
    local saved=$work/$machine.stored
    boot "$machine" "$rom" 'FEMU: variable stored' "$@" --disk "$work/disk" --save-flash "$saved" \
        2>&1 | tee "$work/$machine.store.log"
    check_flash "$rom" "$saved" "$start" "$end"
    # Start a new machine with only flash carried over, not CMOS, RAM or disk writes.
    boot "$machine" "$saved" 'FEMU: variable restored' "$@" --disk "$work/disk" --save-flash "$work/$machine.restored" \
        2>&1 | tee "$work/$machine.restore.log"
    cmp "$saved" "$work/$machine.restored"
}

variables() {
    compose lenovo-x220-uefi-ui
    "$bin/examples/with-ifd" "$work/lenovo-x220-uefi-ui/lenovo-x220-8m.pflash" 500000 > "$work/uefi.rom"
    persist_variable x220 "$work/uefi.rom" $((0x500000)) $((0x560000)) "${ddr3[@]}"
}

check_host() {
    grep -Fq 'permanent SMI returned on all 2 CPUs' "$1"
    grep -Eq '^nvme: [1-9][0-9]* reads, .*\(0 dma violations\)' "$1"
}

compose_amd() {
    local build=$1-uefi-ui
    # femu starts the x86 stage after PSP handoff. Only the directory
    # geometry is needed from the parity fixture, never a vendor BIOS.
    cargo +stable run --manifest-path ../../Cargo.toml --release --locked -p fstart-image-build \
        --example amd-parity-donor -- "$bundles/$build.bundle.zip" "$work/$1.donor"
    compose "$build" --donor "$work/$1.donor"
}

mj11_host() {
    local rom=$work/gigabyte-mj11-ec1-uefi-ui/gigabyte-mj11-ec1.rom
    compose_amd gigabyte-mj11-ec1
    boot mj11 "$rom" 'Found 1 boot entries' --cores 2 --disk "$work/disk" --spi-lock \
        --save-flash "$work/mj11.locked" --event-log "$work/locked.events" 2>&1 | tee "$work/locked.log"
    check_host "$work/locked.log"
    grep -Fq 'BMC power restore policy' "$work/locked.log"
    grep -Fq 'SPI100 BLOCKED (write_protected) addr=0xcc0000 len=0x1000' "$work/locked.events"
    grep -Fq 'variables will be volatile' "$work/locked.log"
    cmp "$rom" "$work/mj11.locked"
    persist_variable mj11 "$rom" $((0xcc0000)) $((0xd00000)) --cores 2
    check_host "$work/mj11.store.log"
    check_host "$work/mj11.restore.log"
}

# Stop after the firmware reads the ESP, before the boot menu countdown.
server_boot() {
    local machine=$1 image=$2; shift 2
    boot "$machine" "$image" 'Found 1 boot entries' --cores 2 --disk "$work/disk" \
        --save-flash "$work/$machine.saved" "$@" 2>&1 | tee "$work/$machine.log"
    check_host "$work/$machine.log"
}

s8030() {
    compose_amd tyan-s8030
    local rom=$work/tyan-s8030-uefi-ui/tyan-s8030.rom
    # Both generations must mount the lower half's FFS and share one store.
    server_boot s8030-rome "$rom"
    grep -Fq 'rome ramstage: entered' "$work/s8030-rome.log"
    grep -Fq 'mounting memory-mapped FFS at 0xff600000' "$work/s8030-rome.log"
    grep -Fq 'Default keys enrolled and persisted successfully' "$work/s8030-rome.log"
    check_flash "$rom" "$work/s8030-rome.saved" $((0xcc0000)) $((0xd00000))
    server_boot s8030-milan "$work/s8030-rome.saved"
    grep -Fq 'milan ramstage: entered' "$work/s8030-milan.log"
    grep -Fq 'mounting memory-mapped FFS at 0xfd00600000' "$work/s8030-milan.log"
    grep -Fq 'Loaded Secure Boot keys: PK=1' "$work/s8030-milan.log"
    cmp "$work/s8030-rome.saved" "$work/s8030-milan.saved"
    for gen in rome milan; do
        grep -Fq 'AST2500: native 1024x768' "$work/s8030-$gen.log"
    done
}

s8040() {
    compose_amd tyan-s8040
    local rom=$work/tyan-s8040-uefi-ui/tyan-s8040.rom
    # Force the first link down. Only the second drive may see disk I/O.
    server_boot s8040 "$rom" --nvme "m2-2=$work/disk" --nvme-fault m2-1=training \
        --event-log "$work/siena.events"
    grep -Eq 'MPIO NVMe m2-1 .* down training$' "$work/siena.events"
    grep -Fxq 'nvme: 0 reads, 0 writes (0 dma violations) slot=m2-1' "$work/s8040.log"
    grep -Eq '^nvme: [1-9][0-9]* reads, .*\(0 dma violations\) slot=m2-2$' "$work/s8040.log"
    grep -Fq 'siena ramstage: entered' "$work/s8040.log"
    grep -Fq 'PSP locked the DF and SMM' "$work/s8040.log"
    grep -Fq 'Default keys enrolled and persisted successfully' "$work/s8040.log"
    check_flash "$rom" "$work/s8040.saved" $((0xcc0000)) $((0xd00000))
    if cmp -s "$rom" "$work/s8040.saved"; then
        echo 'Siena did not populate the variable store' >&2
        return 1
    fi
}

s4056() {
    local rom=$work/s4056.rom
    # The release assembler requires exact vendor halves. Build a disposable
    # test image from the two x86 stages without supplying any donor ROM.
    cargo +stable run --manifest-path ../../Cargo.toml --release --locked -p fstart-image-build \
        --example femu-s4056 -- "$bundles/msi-s4056-uefi-ui.bundle.zip" "$rom"
    local gen
    for gen in genoa turin; do
        local machine=s4056-$gen
        local events=$work/$machine.events
        server_boot "$machine" "$rom" --event-log "$events"
        grep -Fq "$gen ramstage: entered" "$work/$machine.log"
        grep -Eq 'PSP cmd=.*\(LOCK_DF_REG\).*status=0x0$' "$events"
        grep -Eq 'PSP cmd=.*\(SMM_LOCK\).*status=0x0$' "$events"
        grep -Eq 'PSP cmd=.*\(BOOT_DONE\).*status=0x0$' "$events"
        # Neither half reserves a variable store.
        cmp "$rom" "$work/$machine.saved"
    done
    # Turin requires a matching patch to boot. Genoa only warns if absent.
    grep -Fq 'rs: microcode patch 0x1' "$work/s4056-genoa.log"
    grep -Fq 'window=0x0 ' "$work/s4056-genoa.log"
    grep -Fq 'window=0x1000000 ' "$work/s4056-turin.log"
    grep -Fq 'MPIO NVMe m2-1 00:05.1 lane=128 up' "$work/s4056-genoa.events"
    grep -Fq 'MPIO NVMe m2-1 20:03.1 lane=128 up' "$work/s4056-turin.events"
}

mj11_bmc() {
    clang --target=armv5te-none-eabi -c mj11.S -o "$work/mj11.o"
    ld.lld -m armelf -Ttext=0x81000000 -N "$work/mj11.o" -o "$work/mj11.elf"
    compose gigabyte-mj11-ec1-bmc-elf --input "kernel=$work/mj11.elf"
    boot ast2500 "$work/gigabyte-mj11-ec1-bmc-elf/gigabyte-mj11-ec1-bmc-64m.pflash" \
        'MJ11: ELF entered in DRAM' 2>&1 | tee "$work/mj11.log"
    grep -Fq 'dram: trained' "$work/mj11.log"
    grep -Fq 'VGA 32 MiB' "$work/mj11.log"
}

# femu keeps guest disk writes in memory, so the probes can share one ESP.
cases=(x60 x61 x220 mj11_bmc)
result=0
# Run in a separate shell: calling the function in an if disables errexit.
uefi_disk > "$logs/uefi-disk.log" 2>&1 &
if wait "$!"; then
    cases+=(variables mj11_host s8030 s8040 s4056)
else
    echo '::warning::Cannot build UEFI test disk; see uefi-disk.log'
    result=1
fi
# Each case keeps errexit in its own shell. A failed board must not hide another.
pids=()
for test in "${cases[@]}"; do
    "$test" > "$logs/$test.log" 2>&1 &
    pids+=("$!")
done
for i in "${!cases[@]}"; do
    if wait "${pids[i]}"; then
        echo "${cases[i]} passed"
        # ICH8 currently restores BIOSWE but does not freeze the configuration.
        if [[ ${cases[i]} == x61 ]] && ! grep -Fq "$locked" "$logs/x61.log"; then
            echo '::warning::X61 handed off without both SPI and BIOS interface locks'
            grep -F 'FEMU: BILD=' "$logs/x61.log"
        fi
    else
        echo "::warning::femu ${cases[i]} failed; see ${cases[i]}.log"
        tail -40 "$logs/${cases[i]}.log"
        result=1
    fi
done
exit "$result"

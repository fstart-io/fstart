//! Removable-media boot probe. The second invocation must find the variable
//! before it makes any writes. Only the SPI image survives between runs.
#![no_main]
#![no_std]

use r_efi::efi;

fn report(message: &str) -> ! {
    for byte in message.bytes() {
        // SAFETY: this test runs at ring zero with femu's 16550 on COM1.
        unsafe { core::arch::asm!("out dx, al", in("dx") 0x3f8u16, in("al") byte) };
    }
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    report("variable probe panicked")
}

#[unsafe(no_mangle)]
extern "efiapi" fn efi_main(_: efi::Handle, table: *mut efi::SystemTable) -> ! {
    let mut guid = efi::Guid::from_fields(
        0x624f8c5a,
        0x8c1d,
        0x4ab6,
        0x9d,
        0x46,
        &[0x96, 0x78, 0xd3, 0xbb, 0x12, 0x24],
    );
    let mut name = b"FemuTest\0".map(u16::from);
    let attrs = efi::VARIABLE_NON_VOLATILE
        | efi::VARIABLE_BOOTSERVICE_ACCESS
        | efi::VARIABLE_RUNTIME_ACCESS;
    let mut actual_attrs = 0;
    let mut data = [0; 8];
    let mut size = data.len();
    let mut expected = *b"persist!";
    // SAFETY: the firmware supplies a live system table. The name is NUL
    // terminated and the buffers cover the lengths passed to each service.
    unsafe {
        let rt = &*(*table).runtime_services;
        let status = (rt.get_variable)(
            name.as_mut_ptr(),
            &mut guid,
            &mut actual_attrs,
            &mut size,
            data.as_mut_ptr().cast(),
        );
        if status == efi::Status::NOT_FOUND {
            let status = (rt.set_variable)(
                name.as_mut_ptr(),
                &mut guid,
                attrs,
                expected.len(),
                expected.as_mut_ptr().cast(),
            );
            if status == efi::Status::SUCCESS {
                report("FEMU: variable stored");
            }
        } else if status == efi::Status::SUCCESS
            && size == expected.len()
            && actual_attrs == attrs
            && data == expected
        {
            report("FEMU: variable restored");
        }
    }
    report("FEMU: variable failed")
}

//! Proc-macro crate for the `acpi_dsl!` AML inline-assembly macro.

extern crate proc_macro;

mod emit;
mod parse;
mod validate;

use proc_macro::TokenStream;

/// Compile Rust-flavored ASL directly into an AML fragment.
///
/// Literal-only and const-only fragments are const-evaluable and can be placed
/// in a `static`. Literal-only fragments implement `Aml`; fragments with runtime
/// operands return a bound fragment whose `emit` method needs no operand array.
///
/// ```ignore
/// use fstart_acpi_macros::acpi_dsl;
///
/// const UART_BASE: u32 = 0x6000_0000;
/// static UART: fstart_acpi::AmlFragment<10, 0> = acpi_dsl! {
///     Name("UBAS", #{const dword UART_BASE});
/// };
///
/// let irq = 33u32;
/// let runtime = acpi_dsl! { Name("UIRQ", #{dword irq}); };
/// let mut bytes = Vec::new();
/// runtime.emit(&mut bytes).unwrap();
/// ```
#[proc_macro]
pub fn acpi_dsl(input: TokenStream) -> TokenStream {
    let items = match parse::parse_dsl(input.into()) {
        Ok(items) => items,
        Err(e) => return e.to_compile_error().into(),
    };

    if let Err(e) = validate::validate_items(&items) {
        return e.to_compile_error().into();
    }

    emit::emit_items(&items).into()
}

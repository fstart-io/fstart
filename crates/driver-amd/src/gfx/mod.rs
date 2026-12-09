// SPDX-License-Identifier: MIT OR Apache-2.0
//! What an APU's integrated GPU needs from the firmware before the OS
//! driver takes it: the memory it may reach ([`phx`]) and a video BIOS the
//! driver can find ([`atom`]). Raven/Picasso's is [`crate::nbio::rv::gfx`].
pub mod atom;
pub mod phx;

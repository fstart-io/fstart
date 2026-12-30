# The architecture of fstart

fstart is a firmware framework written in Rust. My background is in coreboot and U-Boot, and I drew a lot of inspiration from both projects. If I were to start from scratch with Rust, what would I keep and what would I do differently?

In this book, we’ll follow the making of a firmware image, from compiling the source to putting all the pieces together. Along the way, we’ll explore what it takes to support hundreds of platforms and thousands of mainboards in a single source tree, and how designing for security from the outset shaped fstart.

Throughout the book, we’ll look at ideas fstart borrowed from coreboot and U-Boot, where it took a different approach, and why. We’ll explore how Rust influenced the design of the framework and what it makes easier in the day-to-day work of writing firmware.

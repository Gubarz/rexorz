# GPUI 0.2.2

This directory contains the library, build script, resources, documentation and Apache 2.0 license from Zed's published GPUI 0.2.2 archive. The archive SHA-256 is `979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707`. The normalized Cargo manifest omits the standalone example and integration test targets. [Published crate](https://crates.io/crates/gpui/0.2.2)

The Wayland keyboard handler ignores modifier and key events until it has received a usable keymap. The change backports the proposed upstream fix to this release's keyboard types. [Zed issue 64660](https://github.com/zed-industries/zed/issues/64660) · [Upstream fix](https://github.com/zed-industries/zed/pull/64970)

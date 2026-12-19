# Rust decimal digit conversion

CSharpX contributors adapted two functions from Rust 1.97.1 into the
C function `eight_digits` in [csxx.c](../../csxx.c). The fixed-width
operations use unsigned C arithmetic and an unaligned-safe load. Only a
complete eight-byte range is read. The caller uses a scalar fallback for
shared storage and shorter inputs. A byte swap normalizes big-endian loads.

* [is_8digits in common.rs](https://github.com/rust-lang/rust/blob/1.97.1/library/core/src/num/imp/dec2flt/common.rs) at blob `a140a311c452fe060c8a1616d9a21b7530dcd8b8`.
* [parse_8digits in parse.rs](https://github.com/rust-lang/rust/blob/1.97.1/library/core/src/num/imp/dec2flt/parse.rs) at blob `ee55eadbc7b9ea3cf15d18f91c47c49b9014ba77`.

Copyright (c) The Rust Project Contributors. Used under the
[MIT license](LICENSE-MIT). No Rust runtime is linked to CSharpX programs.

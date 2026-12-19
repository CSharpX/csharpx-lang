# xxHash

The portable XXH32 round, stripe, tail and avalanche operations in
[csxx.c](../../csxx.c) are adapted from Yann Collet's
[xxHash v0.8.3](https://github.com/Cyan4973/xxHash/blob/v0.8.3/xxhash.h),
blob `78fc2e8dbf6db809650fbb59762c5566a71677ca`.
See the [BSD 2-Clause license](LICENSE). The SDK includes the license
and the notice. This implementation uses bounded unaligned loads and
a separate read path for shared arrays. It needs no external library.

The eight reference results and their input generator in
[vector32.rs](../../../tests/vector32.rs) come from
[cli/xsum_sanity_check.c](https://github.com/Cyan4973/xxHash/blob/v0.8.3/cli/xsum_sanity_check.c),
blob `98014d59a4c4d54c22d1e6f96e6b857c97154c86`.

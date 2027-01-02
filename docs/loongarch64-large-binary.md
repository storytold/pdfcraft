# LoongArch (loong64): linking binaries larger than 128 MiB

## Symptom

On `loongarch64-unknown-linux-gnu`, the release `pdfcraft` binary fails to link:

```
error: linking with `cc` failed
/usr/bin/ld: .../libring-*.rlib(...-p256.o): relocation R_LARCH_B26 overflow 0xfffffffff61b20b8
... in function `OPENSSL_memset' ... against symbol `memset@@GLIBC_2.36'
```

The same error can name `libaws_lc_sys-*.rlib` (`bcm.o`, `generate_table`). The CLI
(`pdfcraft-cli`) has a smaller `.text` and links with the default code model.

## Cause

LoongArch `bl` branches use the 26-bit `R_LARCH_B26` relocation, which reaches only
±128 MiB. The release app's linked `.text` is larger than that, so code more than 128 MiB
from the `.plt` cannot call libc with `bl`. Neither GNU `ld` nor `lld` generates long-call
thunks for LoongArch. This is an instruction-set limit, not a bug in PdfCraft, `ring`,
`aws-lc-sys`, or the packaging script, and it is the same on every loong64 Linux
distribution and toolchain.

## Fix: the medium code model

The medium code model emits `pcaddu18i + jirl` (`%call36`, ±128 GiB) for every direct call
instead of `bl`. PdfCraft enables it for the loongarch64 target only, in the repository's
`.cargo/config.toml`:

```toml
[target.loongarch64-unknown-linux-gnu]
rustflags = ["-C", "code-model=medium"]

[env]
CFLAGS_loongarch64_unknown_linux_gnu = "-mcmodel=medium"
CXXFLAGS_loongarch64_unknown_linux_gnu = "-mcmodel=medium"
AWS_LC_SYS_CFLAGS_loongarch64_unknown_linux_gnu = "-DBORINGSSL_NO_STATIC_INITIALIZER -mcmodel=medium"
```

Rust code (including the LTO'ed standard library) uses `-C code-model=medium`. The C code
that the `cc` crate compiles (`ring`, and the other C crates) needs the same model through
the target-specific `CFLAGS`/`CXXFLAGS` variables. `aws-lc-sys` gives its own
target-specific `AWS_LC_SYS_CFLAGS_<target>` precedence over the generic
`AWS_LC_SYS_CFLAGS` and sets `CFLAGS_<target>` from it, so the loongarch-specific entry
carries both `-DBORINGSSL_NO_STATIC_INITIALIZER` (#2916) and `-mcmodel=medium`; without it,
`aws-lc-sys` would overwrite `CFLAGS_loongarch64_unknown_linux_gnu`. Other targets never
read these target-specific names and are unaffected.

Nothing needs to be set in the shell on the build machine when using this checkout:
`packaging/linux/package.sh` runs Cargo from the repository root, which picks up the
config.

### Setting it through the Cargo environment instead

For a build environment that sets its own flags (CI, a distro build) or does not read the
repository config, set the same flags in the environment:

```sh
export CARGO_TARGET_LOONGARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C code-model=medium"
export CFLAGS_loongarch64_unknown_linux_gnu="-mcmodel=medium"
export CXXFLAGS_loongarch64_unknown_linux_gnu="-mcmodel=medium"
export AWS_LC_SYS_CFLAGS="-DBORINGSSL_NO_STATIC_INITIALIZER -mcmodel=medium"
```

Notes:

- `RUSTFLAGS` overrides the `[target.*]` rustflags from `.cargo/config.toml`; if it is
  set, append `-C code-model=medium` to it.
- Cargo's `[env]` does not overwrite a variable already set in the environment. Add
  `force = true` to those entries in `.cargo/config.toml` if the build environment exports
  the same variable name with a different value.

## Rebuilding and checking

Changing rustflags invalidates every Rust artifact, so the whole release build is redone.
After changing the C flags, remove stale C objects as well:

```sh
cargo clean --release -p ring -p aws-lc-sys
./packaging/linux/package.sh --formats "deb rpm tar"
```

To check the toolchain supports it and the flag took effect:

```sh
rustc --print code-models | grep medium                  # prints: medium
objdump -dr target/release/build/ring-*/out/*p256*.o | grep -m1 R_LARCH_CALL36
objdump -dr target/release/build/aws-lc-sys-*/out/*bcm*.o | grep -m1 R_LARCH_CALL36
```

Rust and C objects show `R_LARCH_CALL36` (`pcaddu18i + jirl`) instead of `R_LARCH_B26`
(`bl`). The cost on loong64 is 8 bytes per call site instead of 4 (slightly larger,
slightly slower code).

## Alternative (not used)

Shrinking the binary below 128 MiB of `.text` (for example full LTO, `opt-level = "s"`,
`panic = "abort"`) would also avoid the limit, but it changes optimisation for every
platform, needs the same full rebuild, and is not guaranteed to get under 128 MiB.

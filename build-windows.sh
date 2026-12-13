#!/bin/sh
# Cross-build the Windows exes with ASIO. Usage: ASIO_SDK=/path/to/ASIOSDK ./build-windows.sh
set -e
: "${ASIO_SDK:?set ASIO_SDK to the extracted ASIOSDK folder}"
GCCDIR=$(dirname "$(x86_64-w64-mingw32-g++ -print-file-name=libstdc++.a)")
export CPAL_ASIO_DIR="$ASIO_SDK"
export BINDGEN_EXTRA_CLANG_ARGS="--target=x86_64-pc-windows-gnu -I$ASIO_SDK"
export CXXFLAGS_x86_64_pc_windows_gnu="-I$ASIO_SDK"
# Link the C++ runtime into the exe so no MinGW DLLs are needed.
export CXXSTDLIB_x86_64_pc_windows_gnu="static=stdc++"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-L native=$GCCDIR -C link-arg=-static-libgcc"
cargo build --release --target x86_64-pc-windows-gnu --features asio

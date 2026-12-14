#!/usr/bin/env bash
set -euo pipefail

# Build the same source release on both hosts. These are SDK headers/libraries;
# no GPU or vendor driver is needed on the build runner.
prefix="$PWD/.ci/ffmpeg"
mkdir -p .ci/src
git clone --depth 1 --branch v2.17.0 https://github.com/intel/libvpl.git .ci/src/libvpl
git clone --depth 1 --branch n13.0.19.0 https://github.com/FFmpeg/nv-codec-headers.git .ci/src/nv-codec-headers
git clone --depth 1 --branch v1.4.36 https://github.com/GPUOpen-LibrariesAndSDKs/AMF.git .ci/src/amf
git clone --depth 1 --branch n8.0.1 https://github.com/FFmpeg/FFmpeg.git .ci/src/ffmpeg

cmake_args=(-DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=ON
    -DBUILD_TOOLS=OFF -DBUILD_EXAMPLES=OFF -DBUILD_TESTS=OFF)
if [[ "${RUNNER_OS:-}" == Windows ]]; then
    cmake_args+=(-G Ninja)
fi
cmake -S .ci/src/libvpl -B .ci/src/libvpl-build "${cmake_args[@]}"
cmake --build .ci/src/libvpl-build --config Release --parallel 4
cmake --install .ci/src/libvpl-build --config Release
make -C .ci/src/nv-codec-headers PREFIX="$prefix" install
mkdir -p "$prefix/include/AMF"
cp -R .ci/src/amf/amf/public/include/. "$prefix/include/AMF/"
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
export PATH="$prefix/bin:$PATH"
extra=()
if [[ "${RUNNER_OS:-}" == Windows ]]; then
    # Use MSVC libraries so ffmpeg-sys can link the x86_64-pc-windows-msvc binary.
    native_prefix=$(cygpath -m "$prefix")
    extra+=(--toolchain=msvc --arch=x86_64 --target-os=win64
        "--extra-cflags=-I$native_prefix/include" "--extra-ldflags=-LIBPATH:$native_prefix/lib"
        --enable-d3d11va --enable-dxva2)
else
    extra+=("--extra-cflags=-I$prefix/include" "--extra-ldflags=-L$prefix/lib" --enable-vaapi)
    export LD_LIBRARY_PATH="$prefix/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
cd .ci/src/ffmpeg
./configure --prefix="$prefix" --enable-shared --disable-static --disable-doc --disable-debug \
    --enable-amf --enable-libvpl --enable-nvenc --enable-nvdec "${extra[@]}"
make -j4
make install

if [[ "${RUNNER_OS:-}" == Windows ]]; then
    # FFmpeg's MSVC build creates import libraries beside each component, but
    # its install target only copies the versioned DLLs. ffmpeg-sys-next links
    # against these unversioned import-library names from the SDK lib folder.
    for library in avcodec avformat avutil swscale; do
        import_library="lib${library}/${library}.lib"
        if [[ ! -f "$import_library" ]]; then
            echo "Missing FFmpeg import library: $import_library" >&2
            exit 1
        fi
        cp "$import_library" "$prefix/lib/${library}.lib"
    done
fi

# Fail the job if any requested HEVC/AV1 encoder was silently omitted.
ffmpeg -hide_banner -buildconf > "$prefix/buildconf.txt" 2>&1
ffmpeg -hide_banner -encoders > "$prefix/encoders.txt" 2>&1
for encoder in hevc_amf av1_amf hevc_qsv av1_qsv hevc_nvenc av1_nvenc; do
    grep -w "$encoder" "$prefix/encoders.txt" || { echo "Missing encoder: $encoder" >&2; exit 1; }
done

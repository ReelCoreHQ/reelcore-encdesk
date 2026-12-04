#!/usr/bin/env bash
# MSYS2 MINGW64 里从源码编译 x264 / x265（静态，和 encode 镜像同版本同参数：docker/Dockerfile 的 build 段）。
# 用法：bash scripts/build-x26x.sh <输出目录>
set -euo pipefail
OUT=$(realpath -m "$1")
X264_REF=stable
X265_VERSION=4.1
mkdir -p "$OUT" build && cd build

if [ ! -x "$OUT/x264.exe" ]; then
  rm -rf x264 && git clone --depth 1 --branch "$X264_REF" https://code.videolan.org/videolan/x264.git
  (cd x264 && ./configure --prefix=/tmp/enc --enable-static --disable-opencl --bit-depth=8 --extra-ldflags=-static \
     && make -j"$(nproc)" && cp x264.exe "$OUT/")
fi

if [ ! -x "$OUT/x265.exe" ]; then
  rm -rf "x265_$X265_VERSION"
  curl -fsSL "https://bitbucket.org/multicoreware/x265_git/downloads/x265_${X265_VERSION}.tar.gz" | tar xz
  # x265 4.1 的 CMakeLists 还把 CMP0025 / CMP0054 设成 OLD、最低版本写 2.8：CMake 4（MSYS2 当前版本）直接拒绝。
  # 删掉设 OLD 的几行、声明按 3.5 的策略配置；编出来的程序不变（镜像里 Ubuntu 的 CMake 3.28 走的是同一套源码）
  sed -i '/cmake_policy(SET CMP00[0-9]* OLD)/d' "x265_$X265_VERSION/source/CMakeLists.txt"
  mkdir -p "x265_$X265_VERSION/build/msys" && cd "x265_$X265_VERSION/build/msys"
  # GCC 16 不再间接带进 <cstdint>，x265 的 json11.cpp 用 uint8_t 却没 include：统一预先引入
  cmake -G "MSYS Makefiles" ../../source -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_CXX_FLAGS="-include cstdint" -DHIGH_BIT_DEPTH=ON -DENABLE_HDR10_PLUS=ON -DENABLE_SHARED=OFF -DENABLE_CLI=ON \
        -DSTATIC_LINK_CRT=ON -DCMAKE_EXE_LINKER_FLAGS="-static"
  make -j"$(nproc)"
  cp x265.exe "$OUT/"
  cd ../../..
fi

"$OUT/x264.exe" --version | head -1
"$OUT/x265.exe" --version 2>&1 | head -2

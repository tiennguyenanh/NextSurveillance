#!/bin/bash
# Minimal LGPL ffmpeg: RTSP in, H.264/H.265/M-JPEG decode, scale, raw frames out.
# Built in Debian 12 because it has the same glibc (2.36) and GCC 12.2 as DSM 7.2.
set -e; cd "$(dirname "$0")"
docker run --rm --memory 4g -v "$PWD:/w" -w /w/src node:22-bookworm sh -ec '
apt-get update -qq; apt-get install -y -qq nasm >/dev/null 2>&1
make distclean >/dev/null 2>&1 || true
./configure --disable-everything --disable-autodetect --disable-doc --disable-debug --disable-ffplay --disable-ffprobe --disable-avdevice \
 --enable-network --enable-protocol=tcp,udp,rtp,pipe,file --enable-demuxer=rtsp,rtp,sdp,mov,matroska --enable-parser=h264,hevc,mjpeg \
 --enable-decoder=h264,hevc,mjpeg,rawvideo --enable-encoder=rawvideo --enable-muxer=rawvideo --enable-filter=scale,select,pad,format,null
make -j6 ffmpeg; strip -o ../ffmpeg ffmpeg; make distclean >/dev/null; chown -R '"$(id -u):$(id -g)"' /w'

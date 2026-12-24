#!/bin/sh
# Which H.264 packets the FFmpeg patch keeps from the decoder, run from the patch's own code.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
patch=$here/../board/rpi/patches/ffmpeg/0003-avcodec-v4l2_m2m_dec-skip-non-reference-pictures.patch
tmp=$(mktemp -d)
trap 'rm -rf "${tmp:?}"' EXIT
{
    cat <<'C'
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
static const uint8_t *avpriv_find_start_code(const uint8_t *p, const uint8_t *end, uint32_t *state)
{
    while (p < end) {
        *state = *state << 8 | *p++;
        if ((*state & 0xffffff00) == 0x100)
            break;
    }
    return p;
}
C
    sed -n '/^+static int h264_only_nonref/,/^+}/s/^+//p' "$patch"
    cat <<'C'
#define SKIPPED(...) ({ const uint8_t b[] = { __VA_ARGS__ }; h264_only_nonref(b, b + sizeof b); })
#define NAL(header) 0, 0, 1, header, 0x88
int main(void)
{
    assert(SKIPPED(NAL(0x01)));                    /* a picture nothing needs */
    assert(SKIPPED(NAL(0x06), NAL(0x01)));         /* with its SEI */
    assert(SKIPPED(NAL(0x01), NAL(0x01)));         /* in two slices */
    assert(!SKIPPED(NAL(0x41)));                   /* a reference */
    assert(!SKIPPED(NAL(0x65)));                   /* a keyframe */
    assert(!SKIPPED(NAL(0x01), NAL(0x21)));        /* one slice is a reference */
    assert(!SKIPPED(NAL(0x67), NAL(0x01)));        /* a new SPS */
    assert(!SKIPPED(NAL(0x68), NAL(0x01)));        /* a new PPS */
    assert(!SKIPPED(NAL(0x09)));                   /* no picture at all */
    assert(!SKIPPED(0));
    return 0;
}
C
} >"$tmp/skip.c"
cc -Wall -o "$tmp/skip" "$tmp/skip.c"
"$tmp/skip"
echo "ffmpeg skip: ok"

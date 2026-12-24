#!/usr/bin/env bash
# Makes the bench clips: os/tests/media/make-clips.sh [dir]. Needs ffmpeg and python3.
# Every picture carries a frame counter and a white flash on the second, every sound a beep on it.
set -uo pipefail
out=${1:-$HOME/.cache/fliks-os/media/bench}
lib=$out/movies
mkdir -p "$lib" "$out/src"
failed=()
export SVT_LOG=1
S=24
U=10 # 4K is slow to encode

# Subtitles: one cue a second, text and bitmap.
for i in $(seq 0 $((S - 1))); do
    printf '%d\n00:00:%02d,000 --> 00:00:%02d,800\nSecond %d\n\n' $((i + 1)) "$i" "$i" "$i"
done >"$out/src/subs.srt"
ffmpeg -v error -nostdin -y -i "$out/src/subs.srt" "$out/src/subs.ass"
python3 - "$out/src/subs.sup" $S <<'PY'
# A white square that moves one step a second, as PGS.
import struct, sys
def seg(t, kind, body): return b"PG" + struct.pack(">IIBH", int(t * 90000), 0, kind, len(body)) + body
W, H, w, h = 1920, 1080, 60, 60
line = bytes([0, 0xC0 | (w >> 8), w & 255, 1, 0, 0])
with open(sys.argv[1], "wb") as f:
    for i in range(int(sys.argv[2])):
        x, y = 100 + i * 70, 950
        win = struct.pack(">BBHHHH", 1, 0, x, y, w, h)
        head = lambda n, state, objects: struct.pack(">HHBHBBBB", W, H, 0x10, n, state, 0, 0, objects)
        rle = line * h
        f.write(seg(i, 0x16, head(i * 2, 0x80, 1) + struct.pack(">HBBHH", 0, 0, 0, x, y)) + seg(i, 0x17, win)
                + seg(i, 0x14, bytes([0, 0, 1, 235, 128, 128, 255]))
                + seg(i, 0x15, struct.pack(">HBB", 0, 0, 0xC0) + (len(rle) + 4).to_bytes(3, "big") + struct.pack(">HH", w, h) + rle)
                + seg(i, 0x80, b""))
        f.write(seg(i + .8, 0x16, head(i * 2 + 1, 0, 0)) + seg(i + .8, 0x17, win) + seg(i + .8, 0x80, b""))
PY

# clip <name> <ext> <ffmpeg arguments...>: skipped when already there.
clip() {
    local name="$1 (2000)" ext=$2
    shift 2
    local file="$lib/$name/$name.$ext"
    [ -s "$file" ] && return 0
    mkdir -p "$lib/$name"
    echo "$name.$ext"
    # Hidden, so that a server scanning meanwhile skips it.
    if ! timeout 900 ffmpeg -hide_banner -v error -nostdin -y "$@" "$lib/$name/.part.$ext"; then
        rm -f "${lib:?}/${name:?}/.part.${ext:?}"
        rmdir "$lib/$name" 2>/dev/null
        failed+=("$name.$ext")
        return 1
    fi
    mv "$lib/$name/.part.$ext" "$file"
}

# pic <size> <rate> [seconds] [extra filters]: the video input.
pic() {
    echo -f lavfi -i "testsrc2=size=$1:rate=$2:duration=${3:-$S},drawbox=x=0:y=0:w=iw/8:h=ih/8:color=white:t=fill:enable='lt(mod(t\,1)\,0.1)'${4:+,$4}"
}
# snd <layout> [seconds] [rate]: a beep a second on every channel.
snd() {
    local map=c0=c0 i=1 n=2
    case $1 in mono) n=1 ;; 5.1) n=6 ;; 7.1) n=8 ;; esac
    while [ $i -lt $n ]; do map="$map|c$i=c0" i=$((i + 1)); done
    echo -f lavfi -i "sine=frequency=440:beep_factor=4:sample_rate=${3:-48000}:duration=${2:-$S},pan=$1|$map"
}

# Most clips are 1080p24 with stereo AAC; only what is under test changes.
P=(-pix_fmt yuv420p)
P10=(-pix_fmt yuv420p10le)
AVC=(-c:v libx264 -preset veryfast)
HEVC=(-c:v libx265 -preset ultrafast -x265-params log-level=error)
AAC=(-c:a aac -b:a 192k)
HD=1920x1080
UHD=3840x2160
MD="master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,50):max-cll=1000,400"
HDR10="log-level=error:repeat-headers=1:hdr10=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:$MD"
HLG="log-level=error:repeat-headers=1:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc"
PQ="setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc"
# shellcheck disable=SC2046 # pic and snd return several arguments
{
    # H.264
    for r in 24000/1001 24 25 50 60; do
        n=${r/24000\/1001/23.976}
        clip "h264 8bit 1080p$n" mkv $(pic $HD $r) $(snd stereo) "${P[@]}" "${AVC[@]}" -b:v 10M "${AAC[@]}"
        clip "h264 10bit 1080p$n" mkv $(pic $HD $r) $(snd stereo) "${P10[@]}" "${AVC[@]}" -b:v 10M "${AAC[@]}"
    done
    clip "h264 interlaced 1080i25" ts $(pic $HD 50 $S interlace) $(snd stereo) "${P[@]}" "${AVC[@]}" -flags +ildct+ilme -x264opts tff=1 -b:v 10M "${AAC[@]}"
    clip "h264 422 10bit 1080p24" mkv $(pic $HD 24) $(snd stereo) -pix_fmt yuv422p10le "${AVC[@]}" -b:v 12M "${AAC[@]}"
    # Converted by the server, and long enough for the bench to judge.
    for r in "1280x720 720p" "$HD 1080p"; do
        read -r size n <<<"$r"
        clip "h264 444 $n" mkv $(pic "$size" 24 30) $(snd stereo 30) -pix_fmt yuv444p "${AVC[@]}" -b:v 6M "${AAC[@]}"
    done
    clip "h264 4k30" mp4 $(pic $UHD 30 $U) $(snd stereo $U) "${P[@]}" "${AVC[@]}" -b:v 25M "${AAC[@]}" -movflags +faststart
    clip "h264 720p60" mp4 $(pic 1280x720 60) $(snd stereo 24 44100) "${P[@]}" "${AVC[@]}" -b:v 5M "${AAC[@]}"
    for m in 40 80; do
        clip "h264 ${m}mbps 1080p24" mkv $(pic $HD 24 $S noise=alls=60:allf=t) $(snd 5.1) "${P[@]}" "${AVC[@]}" \
            -b:v ${m}M -minrate ${m}M -maxrate ${m}M -bufsize ${m}M -x264-params nal-hrd=cbr -c:a ac3 -b:a 640k
    done

    # HEVC
    clip "hevc 8bit 1080p25" mkv $(pic $HD 25) $(snd stereo) "${P[@]}" "${HEVC[@]}" -b:v 6M "${AAC[@]}"
    clip "hevc 10bit 1080p60" mkv $(pic $HD 60) $(snd stereo) "${P10[@]}" "${HEVC[@]}" -b:v 10M "${AAC[@]}"
    clip "hevc 8bit 4k24" mkv $(pic $UHD 24 $U) $(snd stereo $U) "${P[@]}" "${HEVC[@]}" -b:v 25M "${AAC[@]}"
    clip "hevc 8bit 4k60" mp4 $(pic $UHD 60 $U) $(snd stereo $U) "${P[@]}" "${HEVC[@]}" -b:v 40M "${AAC[@]}" -tag:v hvc1
    clip "hevc 10bit 4k60" mkv $(pic $UHD 60 $U) $(snd 5.1 $U) "${P10[@]}" "${HEVC[@]}" -b:v 40M -c:a eac3 -b:a 448k
    clip "hevc hdr10 1080p24" mkv $(pic $HD 24) $(snd 5.1) "${P10[@]}" -c:v libx265 -preset ultrafast -x265-params "$HDR10" -b:v 12M -c:a eac3 -b:a 448k
    clip "hevc hdr10 4k60" mkv $(pic $UHD 60 $U) $(snd 5.1 $U) "${P10[@]}" -c:v libx265 -preset ultrafast -x265-params "$HDR10" -b:v 40M -c:a eac3 -b:a 448k
    clip "hevc hlg 1080p50" ts $(pic $HD 50) $(snd stereo) "${P10[@]}" -c:v libx265 -preset ultrafast -x265-params "$HLG" -b:v 10M "${AAC[@]}"
    clip "hevc hlg 4k50" mkv $(pic $UHD 50 $U) $(snd stereo $U) "${P10[@]}" -c:v libx265 -preset ultrafast -x265-params "$HLG" -b:v 30M "${AAC[@]}"
    for m in 40 80; do
        clip "hevc ${m}mbps 4k24" mkv $(pic $UHD 24 $U noise=alls=60:allf=t) $(snd stereo $U) "${P10[@]}" -c:v libx265 -preset ultrafast \
            -x265-params log-level=error:strict-cbr=1:vbv-maxrate=${m}000:vbv-bufsize=${m}000 -b:v ${m}M "${AAC[@]}"
    done

    # AV1, VP9, older codecs
    OPUS=(-c:a libopus -b:a 128k)
    SVT=(-c:v libsvtav1 -preset 10)
    VP9=(-c:v libvpx-vp9 -deadline realtime -row-mt 1)
    clip "av1 8bit 1080p24" mkv $(pic $HD 24) $(snd stereo) "${P[@]}" "${SVT[@]}" -b:v 5M "${OPUS[@]}"
    clip "av1 10bit hdr10 4k24" mkv $(pic $UHD 24 $U "$PQ") $(snd stereo $U) "${P10[@]}" "${SVT[@]}" -b:v 15M "${OPUS[@]}"
    clip "av1 8bit 1080p60" mp4 $(pic $HD 60) $(snd stereo) "${P[@]}" "${SVT[@]}" -b:v 8M "${AAC[@]}"
    clip "vp9 8bit 1080p30" webm $(pic $HD 30) $(snd stereo) "${P[@]}" "${VP9[@]}" -cpu-used 6 -b:v 6M "${OPUS[@]}"
    clip "vp9 10bit 4k24" webm $(pic $UHD 24 $U) $(snd stereo $U) "${P10[@]}" "${VP9[@]}" -cpu-used 8 -b:v 15M "${OPUS[@]}"
    clip "vp9 odd size 853x479" webm $(pic 854x480 25 $S "format=yuv444p,crop=853:479:0:0") $(snd stereo) "${P[@]}" "${VP9[@]}" -cpu-used 6 -b:v 2M "${OPUS[@]}"
    clip "mpeg2 576i25" ts $(pic 720x576 50 $S interlace) $(snd stereo) "${P[@]}" -c:v mpeg2video -flags +ildct+ilme -b:v 6M -aspect 16:9 -c:a mp2 -b:a 192k
    clip "mpeg2 1080i25" ts $(pic $HD 50 $S interlace) $(snd 5.1) "${P[@]}" -c:v mpeg2video -flags +ildct+ilme -b:v 20M -c:a ac3 -b:a 448k
    clip "mpeg2 4by3 576p25" mkv $(pic 720x576 25) $(snd stereo) "${P[@]}" -c:v mpeg2video -b:v 5M -aspect 4:3 -c:a ac3 -b:a 192k
    clip "mpeg4 asp xvid 480p" avi $(pic 720x480 24000/1001) $(snd stereo 24 44100) "${P[@]}" -c:v libxvid -vtag XVID -bf 2 -b:v 3M -c:a libmp3lame -b:a 160k

    # Shapes and timing
    V=("${P[@]}" "${AVC[@]}" -b:v 6M)
    clip "h264 4by3 1440x1080" mp4 $(pic 1440x1080 25) $(snd stereo) "${V[@]}" "${AAC[@]}"
    clip "h264 anamorphic 576p" mkv $(pic 720x576 25 $S setsar=64/45) $(snd stereo) "${V[@]}" "${AAC[@]}"
    clip "h264 scope 1920x804" mkv $(pic 1920x804 24) $(snd stereo) "${V[@]}" "${AAC[@]}"
    clip "h264 size 1366x768" mp4 $(pic 1366x768 30) $(snd stereo) "${V[@]}" "${AAC[@]}"
    clip "h264 portrait 1080x1920" mp4 $(pic 1080x1920 30) $(snd stereo) "${V[@]}" "${AAC[@]}"
    clip "h264 variable rate" mkv $(pic $HD 60 $S "select='lt(t\,8)+not(mod(n\,2))*between(t\,8\,16)+not(mod(n\,5))*gt(t\,16)'") $(snd stereo) "${V[@]}" -fps_mode vfr "${AAC[@]}"
    clip "h264 sound longer than picture" mkv $(pic $HD 24 20) $(snd stereo 30) "${V[@]}" "${AAC[@]}"
    clip "h264 moov at the end" mp4 $(pic $HD 24) $(snd stereo) "${V[@]}" "${AAC[@]}"

    # Sound
    for c in "aac mono mono aac" "aac 5.1 5.1 aac" "aac 7.1 7.1 aac" "ac3 2.0 stereo ac3" "ac3 5.1 5.1 ac3" \
        "eac3 2.0 stereo eac3" "eac3 5.1 5.1 eac3" "dts 2.0 stereo dca" "dts 5.1 5.1 dca" "truehd 2.0 stereo truehd" \
        "truehd 5.1 5.1 truehd" "flac 2.0 stereo flac" "flac 5.1 5.1 flac" "flac 7.1 7.1 flac" "opus 2.0 stereo libopus" \
        "opus 5.1 5.1 libopus" "opus 7.1 7.1 libopus" "pcm 2.0 stereo pcm_s16le" "pcm 5.1 5.1 pcm_s24le" \
        "pcm 7.1 7.1 pcm_s24le" "mp3 2.0 stereo libmp3lame"; do
        read -r codec channels layout encoder <<<"$c"
        clip "audio $codec $channels" mkv $(pic $HD 24) $(snd "$layout") "${V[@]}" -c:a "$encoder" -strict -2
    done
    clip "audio flac 96khz" mkv $(pic $HD 24) $(snd stereo 24 96000) "${V[@]}" -c:a flac -sample_fmt s32
    clip "audio several tracks" mkv $(pic $HD 24) $(snd stereo) $(snd 5.1) $(snd 5.1) -map 0:v -map 1:a -map 2:a -map 3:a "${V[@]}" \
        -c:a:0 aac -c:a:1 ac3 -c:a:2 dca -strict -2 -metadata:s:a:0 language=eng -metadata:s:a:1 language=fre -metadata:s:a:2 language=ger
    clip "no sound" mp4 $(pic $HD 24) "${V[@]}"

    # Subtitles
    for s in "srt srt copy" "ass ass copy" "pgs sup copy" "vobsub sup dvdsub"; do
        read -r name ext codec <<<"$s"
        clip "subtitles $name" mkv $(pic $HD 24) $(snd stereo) -fix_sub_duration -i "$out/src/subs.$ext" "${V[@]}" "${AAC[@]}" -c:s "$codec" -metadata:s:s:0 language=eng
    done
    clip "subtitles mov_text" mp4 $(pic $HD 24) $(snd stereo) -i "$out/src/subs.srt" "${V[@]}" "${AAC[@]}" -c:s mov_text -metadata:s:s:0 language=eng
    clip "subtitles beside the file" mkv $(pic $HD 24) $(snd stereo) "${V[@]}" "${AAC[@]}"
    clip "subtitles on 4k hdr" mkv $(pic $UHD 24 $U) $(snd stereo $U) -i "$out/src/subs.sup" "${P10[@]}" -c:v libx265 -preset ultrafast -x265-params "$HDR10" -b:v 20M "${AAC[@]}" -c:s copy -t $U -metadata:s:s:0 language=eng
}

d="$lib/subtitles beside the file (2000)"
cp "$out/src/subs.srt" "$d/subtitles beside the file (2000).en.srt"
cp "$out/src/subs.ass" "$d/subtitles beside the file (2000).fr.ass"

# Made from other clips. The rotation is a flag in the container, so no encode.
clip "h264 rotated 90" mp4 -display_rotation 90 -i "$lib/h264 4by3 1440x1080 (2000)/h264 4by3 1440x1080 (2000).mp4" -c copy
src="$lib/h264 8bit 1080p24 (2000)/h264 8bit 1080p24 (2000).mkv"
clip "h264 rotated 180" mp4 -display_rotation 180 -i "$src" -c copy
clip "hevc rotated 90 4k" mp4 -display_rotation 90 -i "$lib/hevc 8bit 4k60 (2000)/hevc 8bit 4k60 (2000).mp4" -c copy
cut="$lib/h264 truncated (2000)/h264 truncated (2000).mkv"
if [ ! -s "$cut" ] && [ -s "$src" ]; then
    mkdir -p "${cut%/*}"
    head -c $(($(stat -c %s "$src") * 6 / 10)) "$src" >"$cut"
fi

du -sh "$lib"
echo "$(find "$lib" -type f -regex '.*\.\(mkv\|mp4\|ts\|avi\|webm\)' | wc -l) clips"
[ ${#failed[@]} -eq 0 ] || { printf 'not made: %s\n' "${failed[@]}"; exit 1; }

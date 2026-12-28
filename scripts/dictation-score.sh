#!/usr/bin/env bash
# Score dictation accuracy on the fixed clips. See docs/dictation-accuracy.md.
#
#   scripts/dictation-score.sh                      the default model rows
#   scripts/dictation-score.sh tiny-en large-v3     just these rows
#   scripts/dictation-score.sh --record [rows...]   write the baseline instead of judging
#
# Models are downloaded once into $JUNO_SCORE_MODELS (default
# target/dictation-score/models) at pinned revisions. Nothing is committed.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
data="$root/tauri-plugin-voice-transcription/tests/dictation"
work="$root/target/dictation-score"
models=${JUNO_SCORE_MODELS:-$work/models}

record=()
rows=()
for arg in "$@"; do
  case "$arg" in
    --record) record=(--record) ;;
    -*) echo "unknown option: $arg" >&2; exit 2 ;;
    *) rows+=("$arg") ;;
  esac
done
if [ ${#rows[@]} -eq 0 ]; then
  # large-v3 is 3.1 GB and many times slower on a CPU: ask for it by name.
  rows=(tiny-en small-en large-v3-turbo)
  if [ "$(uname -m)" = "arm64" ]; then
    rows+=(parakeet-tdt parakeet-ctc)
  fi
fi

# Download $1 to $2 and check its SHA-256 ($3), unless a good copy is there.
fetch() {
  local url=$1 dest=$2 sum=$3
  if [ -f "$dest" ] && echo "$sum  $dest" | shasum -a 256 -c - >/dev/null 2>&1; then
    return
  fi
  mkdir -p "$(dirname "$dest")"
  echo "Downloading $(basename "$dest")"
  curl -fsSL --retry 3 -o "$dest.part" "$url"
  echo "$sum  $dest.part" | shasum -a 256 -c - >/dev/null
  mv "$dest.part" "$dest"
}

# The same revisions and files the app downloads (parakeet_model.rs pins the
# Parakeet ones); whisper.cpp's repo is pinned here. Hugging Face dropped
# revision 0bbb45a3 of the TDT repo ("Invalid rev id"), so those three files
# come from Juno's own copy on the models-v1 release (src-tauri/src/model_mirror.rs),
# byte for byte the same files; fetch() still checks each SHA-256.
whisper=https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1
tdt=https://github.com/lacymorrow/juno/releases/download/models-v1
ctc=https://huggingface.co/onnx-community/parakeet-ctc-0.6b-ONNX/resolve/7df2cab7aed886b8b7f80d68a8214007e4847601

row_args=()
for row in "${rows[@]}"; do
  case "$row" in
    tiny-en)
      # Bundled with the app, so it is already in the repo.
      path="$root/tauri-plugin-voice-transcription/models/ggml-tiny.en.bin"
      ;;
    small-en)
      path="$models/ggml-small.en.bin"
      fetch "$whisper/ggml-small.en.bin" "$path" c6138d6d58ecc8322097e0f987c32f1be8bb0a18532a3f88f734d1bbf9c41e5d
      ;;
    large-v3-turbo)
      path="$models/ggml-large-v3-turbo-q5_0.bin"
      fetch "$whisper/ggml-large-v3-turbo-q5_0.bin" "$path" 394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2
      ;;
    large-v3)
      path="$models/ggml-large-v3.bin"
      fetch "$whisper/ggml-large-v3.bin" "$path" 64d182b440b98d5203c4f9bd541544d84c605196c4f7b845dfa11fb23594d1e2
      ;;
    parakeet-tdt)
      path="$models/parakeet-tdt"
      fetch "$tdt/parakeet-tdt-0.6b-v2-encoder.int8.onnx" "$path/encoder-model.int8.onnx" 3e0581fda6ab843888b51e56d7ee78b6d5bc3237ec113af1f732d1d5286aa155
      fetch "$tdt/parakeet-tdt-0.6b-v2-decoder_joint.int8.onnx" "$path/decoder_joint-model.int8.onnx" a449f49acd68979d418651dd2dcb737cc0f1bf0225e009e29ee326354edbf7d3
      fetch "$tdt/parakeet-tdt-0.6b-v2-vocab.txt" "$path/vocab.txt" ec182b70dd42113aff6c5372c75cac58c952443eb22322f57bbd7f53977d497d
      ;;
    parakeet-ctc)
      path="$models/parakeet-ctc"
      fetch "$ctc/onnx/model_int8.onnx" "$path/model_int8.onnx" 4de804b59b7b839ca21b97b5e506e558a859301d9a231a537e43c8f521037348
      fetch "$ctc/onnx/model_int8.onnx_data" "$path/model_int8.onnx_data" 136207926beb9b3bc0779d7a96c179013f51b292c320e96ae7a341ef62ab53d9
      fetch "$ctc/tokenizer.json" "$path/tokenizer.json" f3f1dd45c3889ed2b5bf67180caf05f51d7d7e4948c20e5f24d8c24df9cc47aa
      ;;
    *)
      echo "unknown row: $row (tiny-en small-en large-v3-turbo large-v3 parakeet-tdt parakeet-ctc)" >&2
      exit 2
      ;;
  esac
  row_args+=(--row "$row=$path")
done

# hound reads WAV; the clips are kept as LibriSpeech ships them, in FLAC. The
# few that are WAV already (the quiet-speaker and noise clips, which the unit
# tests read too) are copied as they are.
audio="$work/audio"
rm -rf "$audio"
mkdir -p "$audio"
for wav in "$data"/clips/*.wav; do
  [ -e "$wav" ] || continue
  cp "$wav" "$audio"/
done
for flac in "$data"/clips/*.flac; do
  wav="$audio/$(basename "$flac" .flac).wav"
  if command -v afconvert >/dev/null; then
    afconvert -f WAVE -d LEI16 "$flac" "$wav"
  else
    ffmpeg -nostdin -v error -i "$flac" -c:a pcm_s16le "$wav"
  fi
done

# Optimised, because whisper.cpp unoptimised is unusably slow. Thin LTO and one
# codegen unit would only add build time here.
CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo run --release --manifest-path "$root/tauri-plugin-voice-transcription/Cargo.toml" \
  --example dictation_score -- \
  --manifest "$data/clips.json" \
  --audio "$audio" \
  --baseline "$data/baseline.json" \
  --report "$work/report.json" \
  --summary "$work/summary.md" \
  --date "$(date -u +%F)" \
  ${record[@]+"${record[@]}"} \
  "${row_args[@]}"

# Dictation accuracy clips

Fixed audio for `scripts/dictation-score.sh`. How the score works and the
current numbers are in [`docs/dictation-accuracy.md`](../../../docs/dictation-accuracy.md).

The script converts the FLAC files with `afconvert` on a Mac and needs
`ffmpeg` anywhere else.

## Source and credit

Every file in `clips/` is an unmodified utterance from the `dev-clean` set of
**LibriSpeech** by Vassil Panayotov, Guoguo Chen, Daniel Povey and Sanjeev
Khudanpur ([openslr.org/12](https://www.openslr.org/12/)), licensed under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). File names are the
LibriSpeech utterance ids, and the reference text is the LibriSpeech
transcript. The recordings are readings of public domain books from LibriVox.

The exceptions are the `speech-*.wav` and `noise-*.wav` files, which tune the
caption-boilerplate filter (see the module docs in
`src/caption_boilerplate.rs`, whose unit tests read them too). They are WAV,
mono 16 kHz 16-bit, converted from the originals on Wikimedia Commons. The
speech files are whole recordings; each noise file is a 3.5 s excerpt (the
sigh is 3.4 s, the end of its recording), starting at the offset given.

| File | Original on Wikimedia Commons | By | Licence |
|---|---|---|---|
| `speech-flame-thank-you-very-much.wav` | `LL-Q1860 (eng)-Flame, not lame-thank you very much.wav` (Lingua Libre) | Flame, not lame | CC0 |
| `speech-sapaa-im-fine-thank-you.wav` | `LL-Q1860 (eng)-Sapaa-I'm fine, thank you.wav` (Lingua Libre) | Sapaa | CC0 |
| `speech-wodencafe-you.wav` | `LL-Q1860 (eng)-Wodencafe-you.wav` (Lingua Libre) | Wodencafe | CC0 |
| `speech-grendelkhan-you.wav` | `LL-Q1860 (eng)-Grendelkhan-you.wav` (Lingua Libre) | Grendelkhan | CC0 |
| `noise-cough.wav` | `Cough 2.ogg`, from 0.95 s | ezwa | Public domain |
| `noise-sigh.wav` | `Three sighs.ogg`, from 8.85 s | ezwa | Public domain |
| `noise-breath.wav` | `Breathing man.ogg`, from 6.55 s | hugh | Public domain |
| `noise-typing.wav` | `Typing medium speed.ogg`, from 23.81 s | teto_yasha | Public domain |
| `noise-heavy-breathing.wav` | `Heavy breathing 3.ogg`, from 29.88 s | ezwa | Public domain |
| `noise-laptop-keyboard.wav` | `Laptop keyboard.ogg`, from 32.23 s | russiandoll | Public domain |

## `clips.json`

One entry per scored clip: an `id`, the reference `text`, and `parts` played in
order. A part is a file (optionally a `from_ms`..`to_ms` slice of it),
`silence_ms` of faint room noise, or `tap_ms` of louder broadband noise that is
not speech. A file part may set `peak_dbfs`, which scales it so its loudest
100 ms is at that level. The kinds:

- `single`: one utterance as recorded.
- `pause_between_sentences`: utterances by one reader with a pause between.
- `pause_mid_sentence`: one utterance split at a gap between words, with a
  pause inserted. This is a person stopping to think.
- `quiet_after_pause`: a quiet speaker (`peak_dbfs` -40) saying a stock
  phrase after 2.5 to 3 s of quiet. The caption-boilerplate filter must keep
  it.
- `no_speech`: a hold with only a non-speech sound in it, and an empty
  reference, so anything typed is an error.
- `short_word_after_cut`: a sentence, a short pause, then one short word, so
  the pause cut leaves a tail under one second (LAC-10093).
- `short_word_alone`: one short word with nothing else, a whole recording under
  one second.
- `noise_tap`: a `tap_ms` of synthetic noise and nothing else, under one
  second, with an empty reference. The `no_speech` clips are real recordings;
  this one is the same idea made repeatable.

Changing the set changes the word count, and the check then refuses the old
baseline. Record a new one in the same change.

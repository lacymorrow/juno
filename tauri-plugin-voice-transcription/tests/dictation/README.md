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

## `clips.json`

One entry per scored clip: an `id`, the reference `text`, and `parts` played in
order. A part is a file (optionally a `from_ms`..`to_ms` slice of it) or
`silence_ms` of faint room noise. Three kinds:

- `single`: one utterance as recorded.
- `pause_between_sentences`: utterances by one reader with a pause between.
- `pause_mid_sentence`: one utterance split at a gap between words, with a
  pause inserted. This is a person stopping to think.

Changing the set changes the word count, and the check then refuses the old
baseline. Record a new one in the same change.

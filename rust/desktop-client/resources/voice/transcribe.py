#!/usr/bin/env python3
"""Local offline speech-to-text for Octop Personal.

Usage:
    python transcribe.py <audio.wav> [model] [language]

Prints only the recognized text to stdout (one line). All diagnostics go to
stderr so the Rust caller can treat stdout as the clean transcript. The model
is downloaded once from the Hugging Face mirror on first use, then cached
locally; no network is required afterwards.
"""

import sys
import os


def main() -> int:
    if len(sys.argv) < 2:
        print("usage: transcribe.py <audio.wav> [model] [language]", file=sys.stderr)
        return 2
    audio = sys.argv[1]
    model_name = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else "base"
    language = sys.argv[3] if len(sys.argv) > 3 and sys.argv[3] else "zh"
    if not os.path.isfile(audio):
        print(f"audio not found: {audio}", file=sys.stderr)
        return 3
    try:
        # Honour a user-configured mirror; default to the China mirror so the
        # first-run download works in mainland China. Later runs use the cache.
        if not os.environ.get("HF_ENDPOINT"):
            os.environ["HF_ENDPOINT"] = "https://hf-mirror.com"
        # Compatibility shim: faster-whisper calls av.open(..., metadata_errors=)
        # but some PyAV builds reject that keyword. Strip it so decoding works
        # across PyAV versions without pinning a specific wheel.
        try:
            import av as _av
            _orig_open = _av.open

            def _open_compat(*args, **kwargs):
                kwargs.pop("metadata_errors", None)
                return _orig_open(*args, **kwargs)

            _av.open = _open_compat
        except Exception:
            pass
        from faster_whisper import WhisperModel
    except Exception as exc:  # dependency missing
        print(f"FASTER_WHISPER_MISSING: {exc}", file=sys.stderr)
        return 4
    try:
        model = WhisperModel(model_name, device="cpu", compute_type="int8")
        segments, _info = model.transcribe(
            audio,
            language=language if language != "auto" else None,
            beam_size=5,
            # vad_filter downloads a separate silero model via huggingface-hub,
            # which breaks on some Python builds (open() metadata_errors).
            # Plain transcription is reliable and needs no extra download.
            vad_filter=False,
        )
        text = "".join(seg.text for seg in segments).strip()
        print(text)
        return 0
    except Exception as exc:
        print(f"TRANSCRIBE_FAILED: {exc}", file=sys.stderr)
        return 5


if __name__ == "__main__":
    sys.exit(main())

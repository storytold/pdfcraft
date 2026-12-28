# pdfcraft-platform

Layer L7 holds operating-system services that both the desktop app (`pdfcraft-ui-egui`) and the automation tools (`pdfcraft-automation`) need. Those two crates sit on the same layer and can't depend on each other, so a helper they share lives here instead of being copied into each (`xtask/src/layers.rs` allows both edges). It has no UI dependencies; macOS filesystem calls use the safe `rustix` wrapper.

## Local speech

The speech module provides an opt-in, bounded playback worker with installed Windows WinRT voices and in-memory MediaPlayer audio, macOS system `say` voices, and Linux `espeak-ng` voices. The Unix commands receive UTF-8 stdin without a shell and produce WAV audio in an owner-private temporary directory; safe Rodio/CPAL playback supplies same-position pause/resume. Temporary data is removed before playback or on cancellation/error. No unsafe code, network, linked copyleft speech engine or packaged voice models are added. FreeBSD/web return an explicit unsupported error. Injected backends and silent real-sink tests cover cancellation, controls and English/Italian voices. Native synthesis checks are opt-in. See [Read out loud](../../docs/read-aloud.md).

Native worker construction can be retried by the next voice-discovery or playback request after the worker exits (for example, after installing a missing local engine). Injected backends are one-shot: a terminated injected worker reports an error until the host supplies a new backend; it never falls back to a native service.

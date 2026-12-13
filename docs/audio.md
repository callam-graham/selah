# Audio

In a browser, an `<audio>` element plays the original file, and the browser and
the system decide the rest. The apps have their own engine, `app/audio`, and
this is about that one.

## What it does

The original file goes from the server to the app as it is, and the app decodes
it in Rust and gives the samples to the device.

- **At the file's own rate.** The device is set to 44.1 kHz for a CD and to
  96 kHz for a 96 kHz file. Only a device that cannot do the rate gets a
  conversion, to a whole multiple if there is one.
- **At the file's own depth.** 32-bit integers where the device takes them,
  which hold 16, 24 and 32-bit samples exactly.
- **Without gaps.** A track is decoded into the same buffer right behind the one
  before it. Encoder padding is trimmed. Only a change of sample rate or channel
  count interrupts, since the device has to be set again.
- **Without surprises from the network.** The buffer holds six seconds, and a
  dropped connection is picked up where it stopped.

Samples are `f64` between decoder and output. Every integer sample up to 32
bits is exact in it, so a file that needs nothing done arrives unchanged. The
tests in `app/audio/tests` decode FLAC, ALAC and WAV and compare every sample,
and play an album split in three and compare it with the whole.

## The signal path

The player shows what happens to the samples, for example
`FLAC 24-bit / 96 kHz → i32 96 kHz`. Everything that changes them is named:

| | |
|---|---|
| ReplayGain | Off unless chosen. Held back where it would clip |
| Volume | Below 100 %. Use the amplifier's and leave this one alone |
| Channels | Mono to both speakers, or surround mixed to stereo |
| Rate | Converted with a band-limited filter in 64-bit |
| Depth | Reduced to 16 bits with dither, for a device that takes no more |
| The system | May mix or convert, unless the device is a direct one |

**Bit-perfect** is shown only when none of these apply, the file is lossless
and the device is direct.

## Direct devices

On Linux, an ALSA `hw:` device is the hardware, with no sound server between.
Choose one in the settings. While it plays nothing else can use it, and it is
busy if PipeWire is using it. The player lets go ten seconds after a pause.

Some USB converters take 24-bit samples only packed in three bytes, which
[cpal](https://github.com/RustAudio/cpal) does not offer. They show up with 16
bits. Their "(converting)" entry goes through ALSA's `plug`, which packs the
bytes; that loses nothing at a rate the device has, but ALSA does not tell the
player so, and it is not called bit-perfect.

PipeWire runs at 48 kHz unless it is told of other rates. To let it follow the
file, set `default.clock.allowed-rates = [ 44100 48000 88200 96000 176400 192000 ]`.

On Android the engine uses AAudio. The system mixes and often converts, so
nothing is bit-perfect there. On Windows and macOS, where the app has not been tried, the engine uses the shared
system output.

## Formats

| | |
|---|---|
| FLAC, ALAC, WAV, AIFF, CAF | Decoded by [symphonia](https://github.com/pdeljanov/Symphonia), exactly |
| MP3, Vorbis | symphonia, without the encoder's padding |
| AAC (LC) | symphonia. The padding at the start and end is not trimmed, which can be heard as a gap of some 20 ms between tracks. HE-AAC plays without its top octave |
| Opus | [opus-decoder](https://crates.io/crates/opus-decoder), which works in 16 bits inside |
| DSD, WavPack, Monkey's Audio | Recognised in the library, not played yet |

ReplayGain is read from the tags; nothing is measured.

## Trying it

```sh
cd app
cargo run -p selah-audio --example play -- --list
cargo run -p selah-audio --example play -- --device alsa:hw:CARD=DAC,DEV=0 file.flac
```

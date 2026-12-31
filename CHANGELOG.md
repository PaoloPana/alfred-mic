# Changelog

## [Unreleased] - yyyy-mm-dd
### Fixed
- The module no longer panics while recording when the noise measured at start-up is high: a threshold out of the scale of the level bar is shown at its end
- A request without response topics no longer stops the module: the reply is sent only if there is a response topic
- The debug build no longer panics when the microphone saturates

### Changed
- The requests received while the module is offline or already recording are discarded, instead of starting other recordings later

## [0.3.0] - 2026-12-31
### Added
- The audio is streamed while recording: the event `user_recorded` now carries `StreamAudio` chunks (binary payload: 16 kHz, mono, 16 bit little endian PCM), closed by an empty chunk with `is_final` set

### Changed
- **Breaking:** the path of the recorded file is now sent with the new event `user_stop_recording`, instead of `user_recorded`
- Replaced `pv_recorder` (Picovoice retired its Rust SDK and yanked every version from crates.io) with a `cpal`-based recorder
- `device` now matches the ALSA device id (e.g. `hw:CARD=Device,DEV=0`) or its description; `default` selects the default input device

### Removed
- `library_path` option: `libpv_recorder.so` is no longer needed

### Modified
- Updated alfred-core to 0.5.0: the transport is now an MQTT 5 broker. In `config.toml` replace `url`, `pub_port` and `sub_port` with `broker_url = "mqtt://127.0.0.1:1883"`; all modules must be on the same alfred-core transport

## [0.2.0] - 2025-01-11

## [0.1.0] - 2025-01-04

### Added
- Added CI/CD 

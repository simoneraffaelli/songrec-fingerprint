# songrec-fingerprint

A standalone Rust library for Shazam-compatible audio fingerprinting, extracted from [SongRec](https://github.com/marin-m/SongRec). Designed to be embedded into Android applications via the NDK (as a `staticlib` or `cdylib`), with all desktop/Linux-only dependencies removed.

## Origin

This library is a stripped-down extraction of the fingerprinting core from SongRec — an open-source Shazam client for Linux. The original codebase depends on GTK4, libsoup3, PulseAudio, FFmpeg, and other desktop-only libraries. This version removes all of those and retains only the pure algorithmic and networking logic needed to:

1. Generate a Shazam-compatible audio fingerprint from raw PCM samples.
2. Encode/decode the fingerprint in Shazam's proprietary binary format.
3. Send the fingerprint to Shazam's API and receive song metadata.

## Architecture

```
songrec-fingerprint/
└── src/
    ├── lib.rs                          # Crate root — re-exports the fingerprinting module
    └── fingerprinting/
        ├── mod.rs                      # Module declarations
        ├── algorithm.rs                # Core DSP: FFT, peak detection, signature generation
        ├── signature_format.rs         # Binary signature encode/decode + base64 URI format
        ├── communication.rs            # Shazam API HTTP client (reqwest-based)
        ├── hanning.rs                  # Pre-computed Hanning window coefficients (2048 values)
        └── user_agent.rs              # 100 Android user-agent strings for request spoofing
```

## Module Details

### `algorithm.rs` — Fingerprint Generation

This is the heart of the library. It implements the same spectral peak-based fingerprinting algorithm that Shazam uses on its mobile clients.

**Entry point:**

```rust
SignatureGenerator::make_signature_from_buffer(f32_mono_16khz_buffer: &[f32]) -> DecodedSignature
```

**How it works, step by step:**

1. **Input conversion** — The input `f32` PCM buffer (mono, 16 kHz) is clamped to `[-1.0, 1.0]` and converted to `i16` samples.

2. **Ring buffer filling** — Samples are fed in chunks of 128 into a 2048-sample ring buffer. This ring buffer represents the current sliding window of audio.

3. **Hanning window + FFT** (`do_fft`) — Every 128 new samples:
   - The 2048-sample ring buffer is reordered (latest samples at end) and multiplied element-wise by the Hanning window coefficients from `hanning.rs`.
   - A real-valued FFT (via `chfft::RFft1D`) is computed, yielding 1025 complex frequency bins.
   - The complex bins are converted to power magnitudes: $|X[k]|^2 = \text{Re}^2 + \text{Im}^2$, then scaled by $\frac{1}{2^{17}}$.
   - Results are stored in a 256-slot ring buffer of FFT frames.

4. **Peak spreading** (`do_peak_spreading`) — Each new FFT frame is spread in both:
   - **Frequency domain**: each bin takes the max of itself and its 2 right neighbors.
   - **Time domain**: the spread values are propagated backwards to frames at offsets 1, 3, and 6 in the past.

   This creates a "blurred" version of the spectrogram that is used as a threshold map for peak detection.

5. **Peak recognition** (`do_peak_recognition`) — After at least 46 FFT frames have been processed:
   - For each frequency bin (10–1014), the algorithm checks if the original (non-spread) FFT magnitude at frame `t-46` exceeds:
     - The spread value at the same bin in adjacent frequencies (offsets -10, -7, -4, -3, +1, +2, +5, +8).
     - The spread value at the same bin across multiple past and future time offsets.
   - Peaks that survive both tests are **local maxima** in both time and frequency.
   - A parabolic interpolation refines the exact frequency of each peak using the magnitudes of adjacent bins.
   - The peak's corrected frequency is classified into one of four **frequency bands**:

     | Band            | Range (Hz)    |
     |-----------------|---------------|
     | `_250_520`      | 250 – 519     |
     | `_520_1450`     | 520 – 1,449   |
     | `_1450_3500`    | 1,450 – 3,499 |
     | `_3500_5500`    | 3,500 – 5,500 |

   - Peaks outside 250–5,500 Hz are discarded.

6. **Output** — A `DecodedSignature` containing the sample rate (16,000 Hz), total sample count, and a `HashMap<FrequencyBand, Vec<FrequencyPeak>>` of all detected peaks with their FFT pass number, magnitude, and corrected frequency bin.

### `signature_format.rs` — Binary Signature Format

Handles Shazam's proprietary binary signature encoding. This is the wire format that gets sent to the API.

**Binary layout (48-byte header):**

| Offset | Size | Field | Description |
|--------|------|-------|-------------|
| 0 | 4 | `magic1` | Fixed `0xcafe2580` |
| 4 | 4 | `crc32` | CRC-32 of everything after byte 8 |
| 8 | 4 | `size_minus_header` | Total payload size (excluding 48-byte header) |
| 12 | 4 | `magic2` | Fixed `0x94119c00` |
| 16 | 12 | `void1` | Padding (3 × u32) |
| 28 | 4 | `shifted_sample_rate_id` | Sample rate ID left-shifted by 27 bits |
| 32 | 8 | `void2` | Padding (2 × u32) |
| 40 | 4 | `number_samples_plus_divided_sample_rate` | `num_samples + sample_rate × 0.24` |
| 44 | 4 | `fixed_value` | `(15 << 19) + 0x40000` |

After the header comes a TLV (type-length-value) sequence:

- First TLV: tag `0x40000000`, value = payload size (redundant).
- Subsequent TLVs: one per frequency band, tag = `0x60030040 + band_index`, containing a compact encoding of peaks:
  - Each peak is stored as: 1-byte FFT pass offset (or `0xFF` + 4-byte absolute pass number if offset ≥ 255), 2-byte magnitude, 2-byte corrected frequency bin.
  - Peaks are delta-encoded by FFT pass number for compactness.

**Sample rate IDs:**

| ID | Sample Rate |
|----|-------------|
| 1  | 8,000 Hz    |
| 2  | 11,025 Hz   |
| 3  | 16,000 Hz   |
| 4  | 32,000 Hz   |
| 5  | 44,100 Hz   |
| 6  | 48,000 Hz   |

**Public methods:**

```rust
DecodedSignature::decode_from_binary(data: &[u8]) -> Result<Self, Box<dyn Error>>
DecodedSignature::decode_from_uri(uri: &str) -> Result<Self, Box<dyn Error>>
DecodedSignature::encode_to_binary(&self) -> Result<Vec<u8>, Box<dyn Error>>
DecodedSignature::encode_to_uri(&self) -> Result<String, Box<dyn Error>>
```

The URI format is: `data:audio/vnd.shazam.sig;base64,<base64-encoded-binary>`.

### `communication.rs` — Shazam API Client

Sends fingerprint signatures to Shazam's recognition endpoint and returns the raw JSON response.

```rust
recognize_song_from_signature(
    client: &reqwest::Client,
    signature: &DecodedSignature,
) -> Result<serde_json::Value, Box<dyn Error>>
```

**Request format:**

- **Method:** POST
- **URL:** `https://amp.shazam.com/discovery/v5/en/US/android/-/tag/{UUID1}/{UUID2}?sync=true&webv3=true&sampling=true&connected=&shazamapiversion=v3&sharehub=true&video=v3`
- **Body (JSON):**
  ```json
  {
    "geolocation": { "altitude": 300, "latitude": 45, "longitude": 2 },
    "signature": {
      "samplems": <duration_in_ms>,
      "timestamp": <unix_timestamp_ms>,
      "uri": "data:audio/vnd.shazam.sig;base64,..."
    },
    "timestamp": <unix_timestamp_ms>,
    "timezone": "Europe/Paris"
  }
  ```
- **Headers:** A random Android `User-Agent` is selected from `user_agent.rs` to mimic a real Shazam client.
- Two random UUIDs are generated per request for the URL path.

Returns `serde_json::Value` with Shazam's full response (track name, artist, album, etc.), or an error on HTTP 429 (rate limit).

### `hanning.rs` — Window Function Data

Contains 2,048 pre-computed `f32` Hanning window multipliers. The Hanning (Hann) window is applied to each 2048-sample FFT frame to reduce spectral leakage. The window function is:

$$w[n] = 0.5 \left(1 - \cos\left(\frac{2\pi n}{N-1}\right)\right)$$

These values are stored as a constant array rather than computed at runtime.

### `user_agent.rs` — Request Spoofing

An array of 100 real Android Dalvik user-agent strings (e.g., `Dalvik/2.1.0 (Linux; U; Android 6.0.1; SM-G920F Build/MMB29K)`). One is chosen at random for each API request to avoid Shazam's bot detection.

## What Was Removed (vs. SongRec)

| Component | Reason |
|-----------|--------|
| `make_signature_from_file()` | Depended on `rodio` (audio file decoding) and `ffmpeg` (fallback for WMA/AAC/MP4). Your Android app handles audio capture natively. |
| `ffmpeg_wrapper.rs` | FFmpeg CLI subprocess — not available on Android. |
| `rodio` dependency | Desktop audio I/O library. Not needed when receiving raw PCM from Android's AudioRecord. |
| `soup3` (libsoup) | GNOME HTTP client. Replaced with `reqwest` + `rustls-tls`. |
| `gettextrs` | GNU gettext internationalization. Replaced with plain English strings. |
| `glib` | GNOME base library. Not needed. |
| GUI modules | GTK4/libadwaita interface code. |
| PulseAudio/CPAL | Linux audio backends. |
| MPRIS/KSNI | Linux desktop integration (media player, system tray). |

## Dependencies

| Crate | Purpose |
|-------|---------|
| `chfft` | Real-valued FFT (RFft1D) for spectral analysis |
| `byteorder` | Little-endian binary reads/writes for signature format |
| `crc32fast` | CRC-32 checksums in signature headers |
| `base64` | Base64 encoding for signature URIs |
| `serde_json` | JSON serialization for Shazam API requests/responses |
| `uuid` | UUID v4 generation for API request URLs |
| `rand` | Random user-agent selection |
| `reqwest` | HTTP client (with `rustls-tls` — no OpenSSL needed) |
| `tokio` | Async runtime for reqwest |

All dependencies are pure Rust or have Android NDK compatibility. No system C libraries (OpenSSL, libsoup, GTK, etc.) are required.

## Usage Example

```rust
use songrec_fingerprint::fingerprinting::algorithm::SignatureGenerator;
use songrec_fingerprint::fingerprinting::communication::recognize_song_from_signature;

// Step 1: Capture audio from Android's AudioRecord API as mono 16 kHz f32 PCM
// (typically 12 seconds of audio for best results)
let pcm_samples: Vec<f32> = capture_audio_from_android();

// Step 2: Generate the fingerprint
let signature = SignatureGenerator::make_signature_from_buffer(&pcm_samples);

// Step 3: Send to Shazam API
let client = reqwest::Client::new();
let result = recognize_song_from_signature(&client, &signature).await?;

// Step 4: Parse the response
if let Some(track) = result["track"].as_object() {
    let title = track["title"].as_str().unwrap_or("Unknown");
    let artist = track["subtitle"].as_str().unwrap_or("Unknown");
    println!("Recognized: {} - {}", artist, title);
}
```

## Android Integration

This crate outputs three library types:
- **`lib`** — Standard Rust library for use in other Rust code.
- **`staticlib`** — Static `.a` archive for linking into Android NDK C/C++ code.
- **`cdylib`** — Shared `.so` library for JNI calls from Kotlin/Java.

To cross-compile for Android:

```bash
# Install Android targets
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android

# Build for ARM64 (most common modern Android)
cargo build --release --target aarch64-linux-android
```

You will need the Android NDK linker configured in `~/.cargo/config.toml`:

```toml
[target.aarch64-linux-android]
linker = "/path/to/ndk/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android30-clang"
```

## Audio Input Requirements

The fingerprinting algorithm expects:
- **Format:** 32-bit float PCM (`f32`)
- **Channels:** Mono (1 channel)
- **Sample rate:** 16,000 Hz
- **Duration:** ~12 seconds for optimal recognition (minimum ~3 seconds)

On Android, use `AudioRecord` with `ENCODING_PCM_FLOAT`, `CHANNEL_IN_MONO`, and sample rate `16000`. If your input is at a different sample rate, resample to 16 kHz before passing to `make_signature_from_buffer()`.

## License

GPL-3.0+, same as the original SongRec project.

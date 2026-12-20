# Media Source Extensions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** YouTube plays in T-Shirt, through `MediaSource`, `SourceBuffer` and `SourceBufferList` backed by GStreamer's MSE library.

**Architecture:** The `servo-media-player` crate gets backend-neutral `MediaSource` and `SourceBuffer` traits. The GStreamer backend implements them with `libgstmse` through hand-written bindings, and plays them with `mse://` and `msesrc`. Script adds the DOM interfaces behind the `dom_media_source_enabled` preference, a per-global table of MediaSource object URLs, and an attach path in `HTMLMediaElement`.

**Tech Stack:** Rust, Servo script and WebIDL codegen, servo-media, GStreamer 1.28.10 (`libgstmse-1.0`), objc2 for the app.

**Spec:** [docs/superpowers/specs/2026-12-19-tee-media-source-design.md](../specs/2026-12-19-tee-media-source-design.md)

## Global Constraints

- GStreamer: the official 1.28.10 framework in `/Library/Frameworks/GStreamer.framework/Versions/1.0`. Builds need `~/.cargo/bin` and that framework's `bin` first in `PATH`; tests of anything that loads GStreamer need `DYLD_FALLBACK_LIBRARY_PATH=/Library/Frameworks/GStreamer.framework/Versions/1.0/lib`.
- Preference: `dom_media_source_enabled`, `false` by default in Servo, set to `true` by T-Shirt.
- Supported types: WebM with VP9 and Opus, MP4 with H.264 and AAC. `isTypeSupported` returns `false` for any type naming AV1 (`av01`, `av1`).
- The dummy backend supports no MSE type, and `create_media_source` fails there.
- No extra idle memory: exposing `MediaSource` must not start the media backend. Only a call that needs the backend (`isTypeSupported`, `addSourceBuffer`, attaching) may call `ServoMedia::get()`.
- Plain `<audio>`/`<video>` behaviour does not change.
- Servo tests run one per process: `cargo nextest run` or one `--exact` test per `cargo test` call.
- Format with `RUSTC_BOOTSTRAP=1 rustfmt --edition 2024 --config unstable_features=true --config binop_separator=Back --config imports_granularity=Module --config group_imports=StdExternalCrate <files>`.
- Disk on this Mac is tight (about 12 GB free). Build only the release profile; do not create a new `target/debug`.
- Commit messages: normal prose, ending with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Commit locally; do not push.

## Review Focus

1. A page that navigates away, or removes the media element, while an append is in progress: no crash, and the GStreamer media source and player are freed.
2. `URL.revokeObjectURL` before the URL is assigned to `src`: the media element fails with `MEDIA_ERR_SRC_NOT_SUPPORTED`, as the spec says, instead of hanging.
3. `appendBuffer` while `updating` is true, or after `removeSourceBuffer`: `InvalidStateError`, never a backend call.
4. Long playback: memory stays flat because played data is evicted; an append that does not fit fires `QuotaExceededError`.
5. Seeking to a time that is not buffered yet: the element waits at `HAVE_METADATA` and resumes once the page appends that range, which is how YouTube seeks.

---

### Task 1: Backend-neutral MSE traits

**Files:**
- Create: `components/media/player/media_source.rs`
- Modify: `components/media/player/lib.rs` (module, `StreamType::MediaSource`, `Player::attach_media_source`)
- Modify: `components/media/servo-media/lib.rs` (`Backend` methods)
- Modify: `components/media/backends/dummy/lib.rs`
- Test: `components/media/backends/dummy/tests/media_source.rs`

**Interfaces:**
- Produces, in `servo_media_player::media_source`:
  - `enum MediaSourceError { NotSupported, InvalidState, QuotaExceeded, Type, Backend(String) }`
  - `enum EndOfStreamError { Network, Decode }`
  - `enum AppendMode { Segments, Sequence }`
  - `enum SourceBufferEvent { UpdateEnd, Error(String) }` (serializable, sent through `GenericCallback`)
  - `trait MediaSource: Send + Sync` with `add_source_buffer(&self, mime: &str, events: GenericCallback<SourceBufferEvent>) -> Result<Arc<dyn SourceBuffer>, MediaSourceError>`, `remove_source_buffer(&self, buffer: &Arc<dyn SourceBuffer>) -> Result<(), MediaSourceError>`, `duration(&self) -> f64` (NaN when unknown), `set_duration(&self, seconds: f64) -> Result<(), MediaSourceError>`, `end_of_stream(&self, error: Option<EndOfStreamError>) -> Result<(), MediaSourceError>`, `set_live_seekable_range(&self, start: f64, end: f64) -> Result<(), MediaSourceError>`, `clear_live_seekable_range(&self) -> Result<(), MediaSourceError>`.
  - `trait SourceBuffer: Send + Sync` with `append(&self, data: Vec<u8>) -> Result<(), MediaSourceError>`, `abort(&self) -> Result<(), MediaSourceError>`, `remove(&self, start: f64, end: f64) -> Result<(), MediaSourceError>`, `change_type(&self, mime: &str) -> Result<(), MediaSourceError>`, `buffered(&self) -> Vec<Range<f64>>`, `updating(&self) -> bool`, `mode(&self) -> AppendMode`, `set_mode(&self, mode: AppendMode) -> Result<(), MediaSourceError>`, `timestamp_offset(&self) -> f64`, `set_timestamp_offset(&self, seconds: f64) -> Result<(), MediaSourceError>`, `set_append_window(&self, start: f64, end: f64) -> Result<(), MediaSourceError>`.
- Produces on `Backend`: `fn create_media_source(&self) -> Result<Arc<dyn MediaSource>, MediaSourceError>` (default `Err(NotSupported)`) and `fn is_media_source_type_supported(&self, mime: &str) -> bool` (default `false`).
- Produces on `Player`: `fn attach_media_source(&self, source: Arc<dyn MediaSource>) -> Result<(), PlayerError>` (default `Err(PlayerError::Backend("MSE is not supported".into()))`), and `StreamType::MediaSource`.

- [ ] **Step 1: Write the failing test** `dummy_backend_has_no_media_source` in `components/media/backends/dummy/tests/media_source.rs`: after `ServoMedia::init::<DummyBackend>()`, `ServoMedia::get().is_media_source_type_supported("video/webm; codecs=\"vp9\"")` is `false` and `create_media_source()` is `Err(MediaSourceError::NotSupported)`.
- [ ] **Step 2: Run it.** `cargo test --release -p servo-media-dummy --test media_source`. Expected: FAIL to compile, `no method named is_media_source_type_supported`.
- [ ] **Step 3: Add the module, the enum variant, the trait methods with their defaults, and nothing in the dummy backend beyond what the defaults give.** Every `match` on `StreamType` in the tree gets an arm for `MediaSource` (in the GStreamer player, return `PlayerError::Backend` until Task 3).
- [ ] **Step 4: Run it.** Same command. Expected: PASS. Also `cargo build --release -p servo-media-gstreamer` succeeds.
- [ ] **Step 5: Commit** `media: Add backend-neutral traits for Media Source Extensions`.

### Task 2: GStreamer media sources and source buffers

**Files:**
- Create: `components/media/backends/gstreamer/mse/mod.rs` (safe wrappers), `components/media/backends/gstreamer/mse/ffi.rs` (bindings), `components/media/backends/gstreamer/build.rs` (links `gstmse-1.0` through the `pkg-config` crate, already in `Cargo.lock`)
- Create: `components/media/backends/gstreamer/tests/media_source.rs`, fixtures `components/media/backends/gstreamer/tests/fixtures/bars.mp4` and `bars.webm`
- Modify: `components/media/backends/gstreamer/Cargo.toml`, `components/media/backends/gstreamer/lib.rs`

**Interfaces:**
- Consumes: Task 1 traits.
- Produces: `GStreamerBackend::create_media_source` returning a `GStreamerMediaSource` (wraps `GstMediaSource*`), whose `add_source_buffer` returns a `GStreamerSourceBuffer` (wraps `GstSourceBuffer*`). `GStreamerMediaSource::gst_media_source(&self) -> *mut GstMediaSource` for Task 3. `is_media_source_type_supported` calls `gst_media_source_is_type_supported` after refusing AV1.

- [ ] **Step 1: Make the fixtures**, each about one second, 160×120, with sound:
  ```sh
  gst-launch-1.0 -e videotestsrc num-buffers=30 ! video/x-raw,width=160,height=120,framerate=30/1 ! x264enc key-int-max=15 ! h264parse ! mux. audiotestsrc num-buffers=43 ! avenc_aac ! aacparse ! mux. mp4mux name=mux fragment-duration=500 streamable=true ! filesink location=bars.mp4
  gst-launch-1.0 -e videotestsrc num-buffers=30 ! video/x-raw,width=160,height=120,framerate=30/1 ! vp9enc ! mux. audiotestsrc num-buffers=43 ! opusenc ! mux. webmmux name=mux ! filesink location=bars.webm
  ```
  Expected: two files under 100 KB. If an encoder is missing from the framework, use `vtenc_h264` and record a ruling.
- [ ] **Step 2: Write the failing tests** in `tests/media_source.rs`, each with `ServoMedia::init::<GStreamerBackend>()`:
  - `types`: VP9 WebM, Opus WebM, H.264 MP4 (`avc1.42E01E`) and AAC MP4 (`mp4a.40.2`) are supported; `video/mp4; codecs="av01.0.05M.08"` and `video/x-unknown` are not.
  - `append_fills_buffered`: add a source buffer for `video/mp4; codecs="avc1.42E01E, mp4a.40.2"`, append `bars.mp4`, receive `SourceBufferEvent::UpdateEnd` within 5 s, then `updating()` is false and `buffered()` has one range starting near 0 and ending between 0.9 and 1.1.
  - `append_webm`: the same with `bars.webm`.
  - `bad_data_is_an_error`: appending 4 KB of zeroes yields `SourceBufferEvent::Error(_)`, and the process does not crash.
  - `remove_clears_range`: after `append_fills_buffered`, `remove(0.0, 2.0)` then `UpdateEnd`, and `buffered()` is empty.
  - `append_while_updating_is_refused`: two `append` calls in a row; the second returns `Err(MediaSourceError::InvalidState)`.
- [ ] **Step 3: Run them.** `DYLD_FALLBACK_LIBRARY_PATH=... cargo test --release -p servo-media-gstreamer --test media_source`. Expected: FAIL, `create_media_source` returns `NotSupported`.
- [ ] **Step 4: Write the bindings and wrappers.** `ffi.rs` declares the `gst_media_source_*` and `gst_source_buffer_*` functions listed in `gst/mse/*.h` that the traits need, with `GstMediaSource`, `GstSourceBuffer` and `GstMseSrc` as opaque types, and the `GstSourceBufferAppendMode` and `GstMediaSourceEOSError` enums. Updates are reported through the source buffer's `on-update-end` and `on-error` signals (connect with `glib::Object` from the raw pointer); errors from `GError` map to `MediaSourceError` by `GstMediaSourceError` code (`quota-exceeded` to `QuotaExceeded`, `invalid-state` to `InvalidState`, `type` to `Type`, `not-supported` to `NotSupported`).
- [ ] **Step 5: Run them.** Same command. Expected: 6 passed.
- [ ] **Step 6: Commit** `media: Implement Media Source Extensions with GStreamer's MSE library`.

### Task 3: Playing a media source

**Files:**
- Modify: `components/media/backends/gstreamer/player.rs`
- Test: `components/media/backends/gstreamer/tests/media_source.rs`

**Interfaces:**
- Consumes: Task 2 `GStreamerMediaSource::gst_media_source`.
- Produces: a player created with `StreamType::MediaSource` uses the URI `mse://`, and `attach_media_source` stores the source so that `source-setup` calls `gst_media_source_attach(media_source, msesrc)` on the `GstMseSrc` it is given. `buffered()` and `seekable()` come from the media source while one is attached. `end_of_stream` on the media source leads to `PlayerEvent::EndOfStream`.

- [ ] **Step 1: Write the failing tests**, using the no-GL player context and no video renderer that `components/media/examples` use:
  - `plays_to_the_end`: create a `MediaSource` player, attach a media source, add a source buffer, call `play()`, append `bars.mp4`, wait for `UpdateEnd`, call `end_of_stream(None)`. Expected events within 10 s: `StateChanged(Playing)`, at least one `PositionChanged(p)` with `p > 0.5`, then `EndOfStream`.
  - `seeks_within_buffered`: after the append, `seek(0.5)` yields `SeekDone(t)` with `t` within 0.1 of 0.5.
  - `waits_for_unbuffered_time`: append nothing for the second half (truncate the append window with `set_append_window(0.0, 0.5)`), seek to 0.8; no `EndOfStream` arrives within 2 s; after `set_append_window(0.0, f64::INFINITY)` and appending `bars.mp4` again, `PositionChanged(p)` with `p > 0.8` arrives.
  - `dropping_player_mid_append_frees`: drop the player and media source while an append is in progress; no crash, and a following `plays_to_the_end` sequence in the same test still works.
- [ ] **Step 2: Run them.** Expected: FAIL, `attach_media_source` returns the Task 1 error.
- [ ] **Step 3: Implement the `MediaSource` kind in `player.rs`** following how `StreamType::Stream` registers its source and how `source-setup` handles `servosrc`.
- [ ] **Step 4: Run all of `--test media_source`.** Expected: 10 passed. Then `cargo test --release -p servo-media-gstreamer` (all tests) passes, so plain playback is unchanged.
- [ ] **Step 5: Commit** `media: Play media sources through msesrc`.

### Task 4: MediaSource, SourceBuffer and SourceBufferList in script

**Files:**
- Create: `components/script_bindings/webidls/MediaSource.webidl`, `SourceBuffer.webidl`, `SourceBufferList.webidl` (from the MSE spec, `[Exposed=Window, Pref="dom_media_source_enabled"]`; leave out `MediaSourceHandle`, `handle`, `canConstructInDedicatedWorker`, and the `ManagedMediaSource` members)
- Create: `components/script/dom/mediasource/{mod.rs,mediasource.rs,sourcebuffer.rs,sourcebufferlist.rs}`
- Modify: `components/script/dom/mod.rs`, `components/script_bindings/codegen/Bindings.conf` if a method needs `cx` or `realm`, `components/script_bindings/webidls/URL.webidl` (`static DOMString createObjectURL(MediaSource source)` overload behind the preference), `components/script/dom/url/url.rs`, `components/script/dom/globalscope.rs` (the table), `components/config/prefs.rs` (`dom_media_source_enabled: false`)
- Test: `components/servo/tests/media_source.rs`

**Interfaces:**
- Consumes: Task 1 traits through `ServoMedia::get()`.
- Produces:
  - `GlobalScope::register_media_source(&self, source: &MediaSource) -> ServoUrl` (a `blob:` URL with a fresh UUID and the global's origin), `GlobalScope::media_source_for_url(&self, url: &ServoUrl) -> Option<DomRoot<MediaSource>>`, `GlobalScope::revoke_media_source_url(&self, url: &ServoUrl) -> bool`. `URL.revokeObjectURL` tries the table first, then the Blob store.
  - `MediaSource::attach(&self, element: &HTMLMediaElement) -> Result<Arc<dyn servo_media_player::media_source::MediaSource>, ()>` (fails if not `closed`; creates the backend source, sets `readyState` to `open`, queues `sourceopen`), `MediaSource::detach(&self)` (sets `closed`, empties the lists, queues `sourceclose`), and `MediaSource::duration_changed`/`buffered()` for Task 5.
  - `SourceBuffer` fires `updatestart` synchronously on `appendBuffer`/`remove`, and `update` then `updateend` when the backend sends `UpdateEnd` (queued on the media element task source, as `PlayerEvent`s are); `error` then `updateend` on `Error`, after which the media source runs end of stream with `decode`.

- [ ] **Step 1: Write the failing tests** in `components/servo/tests/media_source.rs`, each loading a `data:` page and reading results from `document.title`, with `dom_media_source_enabled` set to `true` in the `ServoTest` preferences unless noted:
  - `hidden_without_preference` (preference off): `typeof MediaSource` is `"undefined"`.
  - `types`: `MediaSource.isTypeSupported` for `video/webm; codecs="vp9"` is true, for `video/mp4; codecs="av01.0.05M.08"` false.
  - `object_url`: `URL.createObjectURL(new MediaSource())` starts with `blob:`; `revokeObjectURL` on it does not throw.
  - `closed_source_refuses_buffers`: `addSourceBuffer` on a new, unattached `MediaSource` throws `InvalidStateError`.
  - `unsupported_type_refused`: after `sourceopen`, `addSourceBuffer("video/x-unknown")` throws `NotSupportedError`.
- [ ] **Step 2: Run them.** `DYLD_FALLBACK_LIBRARY_PATH=... cargo test --release -p servo --features media-gstreamer --test media_source -- --exact <name>`, one per call. Expected: `hidden_without_preference` passes already; the others FAIL with `MediaSource is not defined`.
- [ ] **Step 3: Add the preference, the WebIDL and the DOM objects.** States and exceptions follow the spec's algorithms; anything the backend does is a call on the Task 1 traits. `appendBuffer` while `updating` or after removal throws `InvalidStateError` without calling the backend (Review Focus 3).
- [ ] **Step 4: Run them.** Expected: the four tests that do not need attaching pass. `unsupported_type_refused` needs Task 5 and stays failing; note it in the ledger.
- [ ] **Step 5: Commit** `script: Add MediaSource, SourceBuffer and SourceBufferList`.

### Task 5: Attaching a MediaSource to a media element

**Files:**
- Modify: `components/script/dom/html/embedded_content/htmlmediaelement.rs`
- Modify: `components/script/dom/mediasource/*.rs`
- Test: `components/servo/tests/media_source.rs`

**Interfaces:**
- Consumes: Task 3 `StreamType::MediaSource` and `attach_media_source`; Task 4 `media_source_for_url`, `MediaSource::attach`/`detach`.
- Produces: `Resource::MediaSource(DomRoot<MediaSource>)` in the resource selection algorithm. A URL that `media_source_for_url` knows is attached instead of fetched; a revoked or unknown MSE URL fails the load with `MEDIA_ERR_SRC_NOT_SUPPORTED`. A new load, `src` change or element drop detaches. `duration`, `buffered`, `seekable` and `readyState` follow the media source while attached.

- [ ] **Step 1: Write the failing tests**, each embedding `bars.mp4` from Task 2 as base64 in the `data:` page (`include_bytes!` in the test):
  - `unsupported_type_refused` (from Task 4) now runs to its assertion.
  - `plays_to_the_end`: a `<video>` with an MSE URL; on `sourceopen`, add a source buffer, append, on `updateend` call `endOfStream()` and `play()`; the title becomes `ended` within 15 s, and `duration` was between 0.9 and 1.1 at `loadedmetadata`.
  - `bad_data_errors`: appending zeroes gives the title `error:3` (`MEDIA_ERR_DECODE` on the element after the source buffer's `error`).
  - `revoked_url_fails`: `revokeObjectURL` before `video.src = url`; title `error:4`.
  - `navigation_mid_append`: start an append and immediately set `location` to another `data:` page; the second page loads (title `second`) and the process does not crash.
- [ ] **Step 2: Run them, one per call.** Expected: FAIL; the element tries to fetch the `blob:` URL.
- [ ] **Step 3: Implement the attach path** in `resource_fetch_algorithm` and `create_media_player`, beside `Resource::Object`, and the readyState and duration updates the MSE spec's "attaching to a media element" and "duration change" algorithms describe.
- [ ] **Step 4: Run all `media_source` tests one per call, then the existing media tests** (`--test media_session`) and the navigation tests. Expected: all pass.
- [ ] **Step 5: Commit** `script: Attach a MediaSource to a media element`.

### Task 6: MSE in T-Shirt, checked on YouTube

**Files:**
- Modify: `ports/tee/mac/src/app.rs` (set `dom_media_source_enabled = true` where the other preferences are set)
- Modify: `ports/tee/mac/bundle_gstreamer.py` only if `libgstmse` is not picked up by the dependency closure
- Modify: `ports/tee/README.md`, `README.md` (limits), the spec's "As built" section, `docs/superpowers/specs/2026-12-16-tee-browser-design.md` (engine change 5)

**Interfaces:**
- Consumes: everything above.

- [ ] **Step 1: Turn the preference on and package.** `ports/tee/mac/package.sh`. Expected: `Created target/release/T-Shirt.app`, with `libgstmse-1.0.0.dylib` in `Contents/MacOS/lib`, and the script's checks for outside references pass.
- [ ] **Step 2: Measure.** App size, idle memory with one blank page, and memory with 5,020 rows, as in the earlier media work (138 MB and 149 MB before). Expected: within 2 MB of before, because nothing starts the backend until a page uses media.
- [ ] **Step 3: YouTube in the automation build** (`cargo build --release -p t-shirt --features automation`, re-bundled and re-signed), on `https://www.youtube.com/watch?v=aqz-KE-bpKQ`: `document.querySelector("video").currentTime` advances over 10 s; `paused` toggles with the `k` key; setting `currentTime = 300` resumes playing near 300 within 15 s; choosing a different quality in the settings menu keeps playing; screenshots show the picture; the row shows the speaker. Then memory every minute for 10 minutes of playback: expected flat within 50 MB after the first minute.
- [ ] **Step 4: Plain media still works:** the WAV, WebM and MP4 pages from the earlier media work play to `ended`.
- [ ] **Step 5: Web-platform-tests.** `./mach test-wpt tests/wpt/tests/media-source --release --pref dom_media_source_enabled=true`. Record how many pass. If there is not enough disk to build servoshell, record a ruling instead and skip.
- [ ] **Step 6: Docs.** Remove "YouTube does not play" from both READMEs; keep the DRM limit (Netflix and other paid streaming services). Add "As built" to the spec with the measurements and the YouTube results.
- [ ] **Step 7: Commit** `tee: Play YouTube and other sites that use Media Source Extensions`.

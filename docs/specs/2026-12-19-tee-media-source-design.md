# Media Source Extensions in T-Shirt

Status: built, 2026-12-19. See "As built" at the end.

## Intent

YouTube does not play in T-Shirt. It is the site the user named first. The page itself already works: a test on 2026-12-19 opened a YouTube video in T-Shirt, and the whole page loaded and laid out correctly, including the player and its controls. The player then showed "Your browser can't play this video", because `typeof MediaSource` is `"undefined"`. YouTube, Twitch and most large video sites stream through Media Source Extensions (MSE): the page downloads pieces of video itself and hands them to the browser through a `MediaSource` object, instead of giving the browser a file to play.

Success: a YouTube video plays in T-Shirt with sound, and pausing, seeking and changes of quality work.

## Goals

- The `MediaSource`, `SourceBuffer` and `SourceBufferList` interfaces of the [MSE spec](https://w3c.github.io/media-source/), as far as YouTube uses them:
  - `MediaSource`: `isTypeSupported`, `addSourceBuffer`, `removeSourceBuffer`, `duration`, `readyState`, `endOfStream`, `setLiveSeekableRange`, `clearLiveSeekableRange`, `sourceBuffers`, `activeSourceBuffers`, and the `sourceopen`, `sourceended` and `sourceclose` events.
  - `SourceBuffer`: `appendBuffer`, `abort`, `remove`, `changeType`, `mode`, `timestampOffset`, `appendWindowStart`, `appendWindowEnd`, `updating`, `buffered`, and the `updatestart`, `update`, `updateend`, `error` and `abort` events.
- `URL.createObjectURL(mediaSource)` and `URL.revokeObjectURL`, and a media element whose `src` is such a URL attaches to the `MediaSource`.
- Video formats: WebM with VP9 and Opus, and MP4 with H.264 and AAC. These are what YouTube sends to a browser that has no AV1.
- Plain `<audio>` and `<video>` keep working exactly as now.

## Non-goals

- DRM (Encrypted Media Extensions). Netflix, Disney+, Prime Video and the like need Widevine, which is not available to Servo. They stay broken.
- `ManagedMediaSource`, MSE in workers (`MediaSourceHandle`), and text tracks inside MSE streams.
- AV1. GStreamer can decode it only in software, so `isTypeSupported` says no to it for now. YouTube then sends VP9 or H.264.
- MSE with Servo's dummy media backend. There, `MediaSource` stays absent.

## Anti-goals

- A broken or hostile stream must not crash or hang T-Shirt. Bad data ends in the spec's `error` event and a media element error, as it would in other browsers.
- Memory must not keep growing while a long video plays. Data that has been played is dropped (the spec's coded frame eviction), and an append that does not fit fails with `QuotaExceededError`.
- No extra memory while no page uses media. The media backend still starts only when a page first uses it.

## Approaches

1. **GStreamer's MSE library (chosen by the user).** GStreamer 1.24 added `libgstmse`, a nearly complete implementation of the MSE spec. It parses the streams, keeps track of buffered ranges, handles seeking, and provides an `msesrc` element that `playbin3` plays. Servo adds the DOM interfaces and hands everything to it. Days of work, not weeks. Costs: GStreamer marks the library as unstable API, so it may change between versions; its bugs become T-Shirt's bugs; and MSE is tied to GStreamer, which a future Windows version may not use.
2. **MSE written in Rust in Servo.** Our own MP4 and WebM parsers and buffer management, feeding decoded frames to any backend. Full control and portable, but weeks to months, because YouTube uses most of the spec.
3. **Making YouTube send plain files.** Dropped: YouTube has mostly stopped offering them, and it would break whenever YouTube changes.

## Design

### Media backend (`components/media`)

- The `player` crate gets backend-neutral traits for a media source and its source buffers. A `MediaSource` creates `SourceBuffer`s for a MIME type, sets the duration, and signals the end of the stream. A `SourceBuffer` appends bytes, aborts, removes a time range, and reports its buffered ranges, its `updating` state and its settings (mode, timestamp offset, append window). The work is asynchronous, as in the spec: a source buffer reports `UpdateStart`, `Update`, `UpdateEnd` and `Error` through a callback that the script thread receives, like `PlayerEvent` today.
- `Backend` gets `create_media_source` and `is_media_source_type_supported`. The dummy backend says no to every type.
- `StreamType` gets a third kind, `MediaSource`. A player of that kind is given its media source before it starts.
- The GStreamer backend implements these with `libgstmse`. There are no Rust bindings for it, so the backend gets small hand-written bindings for the functions it needs, linked through pkg-config like the other GStreamer libraries. The player uses the `mse://` address, and in `source-setup` attaches the `GstMediaSource` to the `msesrc` element, as it now sets up `servosrc` for plain media.
- `ports/tee/mac/bundle_gstreamer.py` bundles `libgstmse` with the rest.

### Script (`components/script`)

- WebIDL from the MSE spec for `MediaSource`, `SourceBuffer` and `SourceBufferList`, and DOM objects for them under `dom/mediasource/`. They follow the spec's algorithms for states, `updating`, and the order of events. The backend does the parsing and buffering.
- `URL.createObjectURL(MediaSource)`: a `blob:` URL that the global keeps in its own table of media sources. Such URLs are never fetched: they only work in the same document, which is what the spec requires.
- `HTMLMediaElement`: when the resource selection algorithm meets a URL from that table, it attaches the `MediaSource` instead of fetching (the spec's "attaching to a media element"). It creates a player of the `MediaSource` kind, fires `sourceopen`, and detaches on a new load. `readyState`, `buffered`, `seekable` and `duration` come from the media source while it is attached.
- A preference, `dom_media_source_enabled`, exposes the interfaces. It is off by default in Servo, as for other unfinished features, and T-Shirt turns it on.

## Checking that it works

- Servo test: a page builds a `MediaSource`, appends a small fragmented MP4 and a small WebM made with GStreamer, and the video reaches `canplay` and plays to the end. Bad data leads to the `error` event, not a crash.
- Web-platform-tests: the 95 tests in `tests/wpt/tests/media-source` are run before and after, and the number that pass is recorded. They measure progress; they are not all expected to pass.
- In the real app, with the automation build: a YouTube video plays with sound, the time advances, pausing and seeking work, a change of quality works, and memory stays flat over 10 minutes of playback. Plain audio and video still play.
- Idle memory and app size are measured before and after, as for the earlier media work.

## Risks

- GStreamer's MSE library is young, and its rough edges may have to be worked around or fixed in Servo. It does evict played data and reports `quota-exceeded`, so memory growth should be handled there.
- `GstPlay` uses `playbin3`, which `msesrc` needs. How the two behave together with seeking is not yet tested.
- YouTube may still turn T-Shirt away for reasons other than MSE, such as how it recognises browsers. That is checked once MSE works.

## Left to the builder

- The exact shape of the traits and of the hand-written bindings.
- How events reach the script thread, following how `PlayerEvent` does it now.
- Which web-platform-tests are expected to pass.

## As built

Built on 2026-12-19, as planned, with these differences.

- **GStreamer's MSE library had to be fixed.** In 1.28.10, and still on GStreamer's main branch, `update_ready_state_for_init_segment` in `gstmsesrc.c` returns without releasing the media source lock while one source buffer has an initialization segment and another has none yet. Every page with separate audio and video source buffers, which is how YouTube works, deadlocks on its first media append. `ports/tee/mac/build_gstmse.sh` builds the library from the official 1.28.10 source (checked against its SHA-256; the signature from Tim Müller, GStreamer's release manager, was checked once by hand) with the one-line `ports/tee/mac/gstmse-unlock.patch`, and `package.sh` puts it in the app. The fix should go upstream.
- **Other gaps in the library, worked around in the wrapper:** it reports the end of an append once the bytes are queued, not parsed, so the end is reported once the buffered ranges have changed and settled for 25 ms (or after half a second); its `remove()` does nothing, so its end is reported at once and played media is only dropped by the library's own eviction; it accepts types that nothing can play, so Servo's codec check runs first; it refuses every new append window start, because a check is the wrong way round, so only values that change are set; and its updating flag is cleared too early, so the wrapper keeps its own. Detaching a media source while its pipeline runs deadlocks, so the player detaches it only once the pipeline is gone.
- **VP9 is refused, like AV1.** On YouTube, VP9 at 720p and 60 frames a second, decoded in software, stalled after about a second in every try on an M-series MacBook Air. With VP9 refused, YouTube sends H.264, which the Mac decodes in hardware.
- **`HTMLMediaElement.buffered`** comes from the media source while one is attached, as the specification says; YouTube decides what to fetch from it.
- The automation build prints what pages log to standard error, which is how YouTube's behaviour was followed.

### Fixed after the first test release

Testing v0.1.0-3 showed YouTube stopping after a skip ahead, and at the start, until Pause and Play were pressed, with flicker while loading. Two causes:

- **`play()` on a playing element paused its player.** In Servo's `HTMLMediaElement::update_media_state`, the branch that pauses the player ran whenever the player was playing and the first branch did not apply, including when the element should go on playing. YouTube calls `play()` on a playing video, so the pipeline sat paused while the page showed it playing. The player is now paused only when the element is not potentially playing. This is in upstream Servo too.
- **Nothing held playback when the media ran out.** `msesrc` stops pushing, but the pipeline clock runs on, so media appended later is too late and skipped (the flicker), and the HTML specification asks for playback to wait. The GStreamer player now checks the media source every 100 ms: with less than 0.2 s buffered ahead of the position in some source buffer it pauses GstPlay, and with 1 s ahead it plays again, reporting the hold as buffering rather than a pause. It uses the position GstPlay reports: querying the pipeline from that thread sometimes left a seek stuck. Nothing is held in the last 0.25 s before the duration, as audio and video end at slightly different times. The page's `readyState` does not drop during a hold, so pages get no `waiting` event.

### Checked

- After the fixes: backend 13 tests (two new: running out of media while playing, with one and with separate audio and video source buffers), Servo 17 (new: `play()` while playing), each run several times one per process. YouTube in the automation build, three runs: playback starts, seeks to 5:00 and 7:00 play on in real time, with no Pause and Play.
- Backend: 11 tests, including separate audio and video (fails with GStreamer's own library, passes with the fixed one). Servo: 16 tests, one per process, including playing to the end, errors, a revoked URL, navigating away during an append, `play()` before any media, `preload="auto"`, separate audio and video with sound for ten seconds, seeking into buffered and unbuffered media, and a change of picture size after a seek. The media session and navigation tests still pass.
- YouTube (Big Buck Bunny, in the automation build): the page offers H.264 and AAC; playback starts within a few seconds and runs in real time (10.6 s to 19.2 s in ten seconds); pausing and resuming work; the row shows the speaker.
- Plain MP4, WebM and WAV still play to the end. Idle memory with one blank page: 102 MB, no processor use. App size: 171 MB, unchanged.

### Known problems

- **Memory:** T-Shirt uses about 1 GB with a YouTube video playing, rising by about 60 MB over ten minutes. Part of that is the YouTube page itself; it was not compared with other browsers.
- A seek right after `endOfStream()` sometimes fails in GStreamer ("not-linked" in `msesrc`).
- Web-platform-tests were not run: building Servo's own browser for them does not fit on this Mac's disk.

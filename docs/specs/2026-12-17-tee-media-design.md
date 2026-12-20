# T-Shirt: audio and video

Short design. Follows the main design in `2026-12-16-tee-browser-design.md`.

## Why

T-Shirt is meant for daily use, and pages that play sound or video do nothing today. Servo can play
media through GStreamer; the app is built without it.

## Goals

- `<audio>` and `<video>` play, with Servo's own controls, in the packaged app.
- The app stays one self-contained `T-Shirt.app`: it needs nothing installed on the Mac it runs on.
- A speaker icon on every Tee row whose page is playing. Clicking it pauses that page; clicking again
  plays it.
- The play/pause key on the keyboard, AirPods and the Now Playing panel in Control Center control the
  page that played last, and show its title and website.
- A page that is playing is never put to sleep to save memory.

## Non-goals

- Media Source Extensions. Servo does not have them, so YouTube, Netflix, Twitch and other sites that
  stream through them will not play. Building them into Servo is a separate, large project.
- Encrypted media (DRM).
- Muting a page without pausing it: Servo has no per-page mute.
- Picture in picture.

## Anti-goals

- Startup getting noticeably slower, or memory with no media playing growing by more than a few MB.
- A broken or missing GStreamer stopping the app from starting: media then fails, pages still work.

## Approaches

1. **Bundle GStreamer's libraries in the app (chosen).** Build with Servo's `media-gstreamer`
   feature against the official GStreamer.framework 1.28.10 and copy the plugins Servo lists, with
   everything they depend on, into `Contents/MacOS/lib`, rewriting their paths to
   `@executable_path/lib/`. Same as Servo's own `mach package`. Costs roughly 100 MB of app size.
2. **Link GStreamer.framework from `/Library/Frameworks`.** Small app, but it only runs on a Mac
   where GStreamer was installed by hand. Breaks the self-contained goal.
3. **Write a media backend on AVFoundation.** Smallest and uses hardware decoding everywhere, but
   means implementing Servo's media player interfaces from scratch: weeks of work. Possible later
   if size matters; GStreamer's `applemedia` plugin already uses the hardware decoder for H.264 and
   HEVC.

## Decided

- GStreamer 1.28.10 from gstreamer.freedesktop.org (checksum and Matthew Waters' signature
  verified). Servo's mirror of 1.22.3 could not be verified and was not used.
- Servo change: a media session action goes to the page the app names, not only to the last page
  that played. `WebView::notify_media_session_action_event` then sends the web view's id, and the
  constellation keeps the active media session per web view.
- The Now Playing panel and media keys use the MediaPlayer framework (`MPNowPlayingInfoCenter`,
  `MPRemoteCommandCenter`). Supported commands: play, pause, toggle play/pause; next and previous
  track and seeking only when Servo reports them.
- Playing state lives in the app per page, from `notify_media_session_event`. Sleeping or closing a
  page clears it.
- `package.sh` copies GStreamer into the app with a script next to it, and fails when the app still
  refers to anything outside macOS and the app itself.

## Left to the builder

- Icon drawing and placement in the row (a speaker SF Symbol, same tint as the other row icons).
- Whether the Now Playing title falls back to the page title when the page sets no metadata.

## As built

- The speaker sits right after the site icon instead of with the hover buttons, so that it does
  not move when the pointer reaches the row.
- Servo started GStreamer as soon as it started, about 20 MB with nothing playing. It now starts
  on first use.
- GStreamer's libraries are kept for this Mac's processor only: 64 MB inside the app, 170 MB for
  the whole app.
- Known Servo problems found: after media ends, its position goes back to 0 and `ended` is false;
  a video that has not loaded shows its length as "Infinity:NaN:NaN".

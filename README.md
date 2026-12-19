# T-Shirt

A web browser for the Mac that keeps your pages in a tree instead of in tabs. Servo draws the pages, and the sidebar is native.

The design, and why it is the way it is: [2026-12-16-tee-browser-design.md](../../docs/superpowers/specs/2026-12-16-tee-browser-design.md).

## Build the app

```sh
ports/tee/mac/package.sh
```

This creates `target/release/T-Shirt.app`, which contains everything that it needs. The first build takes a while, as it includes all of Servo. You need the Xcode command line tools and [rustup](https://rustup.rs). Homebrew's Rust does not work, because it ignores the version that Servo asks for.

Audio and video need the official GStreamer 1.28 for macOS: install both the runtime and the development package from [gstreamer.freedesktop.org](https://gstreamer.freedesktop.org/download/#macos). `package.sh` copies the parts that Servo uses into the app, so the app itself runs on Macs without GStreamer. Tests of the app need to find GStreamer: run them with `DYLD_FALLBACK_LIBRARY_PATH=/Library/Frameworks/GStreamer.framework/Versions/1.0/lib`.

Media Source Extensions, which YouTube needs, come from GStreamer's MSE library. Its 1.28.10 release deadlocks on pages with separate audio and video, so `package.sh` builds it again from the official source with `mac/gstmse-unlock.patch` (`mac/build_gstmse.sh`, which also writes `target/gstmse-out` when given that folder) and puts that copy in the app. Run the backend's MSE tests with `DYLD_LIBRARY_PATH=target/gstmse-out` in front of the GStreamer path. After a GStreamer upgrade, check whether the patch is still needed.

The app's own text uses ABC Areal Mono (see `font` in `mac/src/ui.rs`). Its license allows it inside the app but not in this repository, so `mac/package.sh` copies it from the fonts of the Mac that builds the app, or from the folder in `T_SHIRT_FONTS`. Without it, the app uses the system font.

Tees, sign-ins and settings are in `~/Library/Application Support/T-Shirt`. Set `T_SHIRT_DATA` to use a different folder, for example to try something without risking your own Tees.

## Where things are

| Folder | Contents |
|---|---|
| `core` | The `linktree` crate: the tree, saving, undo, shortcuts and Markdown. It knows nothing about Macs or Servo, so versions for Windows and Linux can use it as it is. |
| `mac` | The app. `app.rs` owns everything, `window.rs` is a browser window, `sidebar.rs` and `cell.rs` are its rows, `page_view.rs` is where Servo draws, and `delegate.rs` is what Servo reports. `updater.rs` installs new releases, which `core/src/update.rs` picks. |

Servo calls the app while it is busy. Never call back into Servo or show a dialog from there: use `defer`, as explained in `mac/src/run_loop.rs`.

## Changes to Servo

They are kept small, so that updates from Servo are easy to merge:

- `NavigationRequest` says what caused a navigation, and from which page.
- A `WebView` can start with a full request instead of only an address.
- Downloads are handed to the app, if the `downloads_enabled` preference is set.
- Cookies can be saved while Servo is running.
- Dropdown menus stay open when their field gets the focus. This was a bug.
- Media session actions go to the page they are sent to, and the media backend starts when a page first needs it.
- Media Source Extensions (`MediaSource`, `SourceBuffer`, `SourceBufferList`), behind the `dom_media_source_enabled` preference, which T-Shirt turns on. The GStreamer backend implements them with GStreamer's MSE library; see `components/media/backends/gstreamer/mse`.

## Test

```sh
cargo test -p linktree
cargo test -p t-shirt
```

Servo's tests need a process each, which `cargo nextest` takes care of: `cargo nextest run -p servo --test navigation`.

To drive the real app, build it with `--features automation` and write commands such as `open https://servo.org`, `key main+t` or `shot /tmp/picture.png` to its standard input. All of them are in `mac/src/automation.rs`.

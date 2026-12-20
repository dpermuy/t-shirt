# T-Shirt

A web browser for the Mac that keeps your pages in a tree instead of in tabs. The WebKit of macOS draws the pages, and the sidebar is native. Everything around WebKit is written in Rust.

The design, and why it is the way it is: [2026-12-16-tee-browser-design.md](../../docs/superpowers/specs/2026-12-16-tee-browser-design.md).

## Build the app

```sh
ports/tee/mac/package.sh
```

This creates `target/release/T-Shirt.app`. Pages are shown by the WebKit that comes with macOS, so the app has nothing else to bundle. You need the Xcode command line tools and [rustup](https://rustup.rs).

The app's own text uses ABC Areal Mono (see `font` in `mac/src/ui.rs`). Its license allows it inside the app but not in this repository, so `mac/package.sh` copies it from the fonts of the Mac that builds the app, or from the folder in `T_SHIRT_FONTS`. Without it, the app uses the system font.

Tees, sign-ins and settings are in `~/Library/Application Support/T-Shirt`. Set `T_SHIRT_DATA` to use a different folder, for example to try something without risking your own Tees. Cookies and other website data are kept by WebKit.

## Where things are

| Folder | Contents |
|---|---|
| `core` | The `linktree` crate: the tree, saving, undo, shortcuts, Markdown and the ad blocker's filter lists. It knows nothing about Macs or WebKit, so versions for Windows and Linux can use it as it is. |
| `mac` | The app. `app.rs` owns everything, `window.rs` is a browser window, `sidebar.rs` and `cell.rs` are its rows, `engine.rs` wraps `WKWebView`, `page_view.rs` holds it, and `delegate.rs` is what pages report. `updater.rs` installs new releases, which `core/src/update.rs` picks. |

`engine.rs` turns WebKit's delegate calls into `Event`s for `delegate.rs`. WebKit calls the app while it is busy, so `delegate.rs` puts its work off with `defer`, as explained in `mac/src/run_loop.rs`. When WebKit waits for an answer, such as to a dialog, it gets a `Reply`, which answers on its own if it is dropped.

Before each navigation, `delegate::prepare_page` gives the page its scripts and rules: `media.js` and `passwords.js`, which run in WebKit's world for the app's own scripts where pages cannot see them, and the ad blocker's content rule lists and scripts. Each Tee has a content controller of its own, so the ad blocker can be off on some sites.

## Test

```sh
cargo test -p linktree
cargo test -p t-shirt
```

To drive the real app, build it with `--features automation` and write commands such as `open https://example.com`, `key main+t` or `shot /tmp/picture.png` to its standard input. All of them are in `mac/src/automation.rs`.

## Servo

T-Shirt began on Servo, in a fork of its repository, and moved to WebKit because WebKit plays video, scrolls and handles today's sites better. The changes it made to Servo are still in this repository's history, but the app no longer uses them, and `update_servo.sh` is no longer run by the release workflow.

# T-Shirt

A web browser for the Mac that keeps your pages in a tree instead of in tabs. The WebKit of macOS draws the pages, and the sidebar is native. Everything around WebKit is written in Rust.

The design, and why it is the way it is: [2026-12-16-tee-browser-design.md](docs/specs/2026-12-16-tee-browser-design.md).

## Build the app

```sh
mac/package.sh
```

This creates `target/release/T-Shirt.app`. Pages are shown by the WebKit that comes with macOS, so the app has nothing else to bundle. You need the Xcode command line tools and [rustup](https://rustup.rs).

The app's own text uses ABC Areal Mono (see `font` in `mac/src/ui.rs`). Its license allows it inside the app but not in this repository, so `mac/package.sh` copies it from the fonts of the Mac that builds the app, or from the folder in `T_SHIRT_FONTS`. Without it, the app uses the system font.

A release is published when the version in `Cargo.toml` changes on `main`, tagged with that version, such as `v1.0.1`. Small changes count up the last number, as in 1.0.1; larger changes and additions the middle one, as in 1.1.0; and major releases the first. Pushes that leave the version as it is release nothing.

Releases are signed with a certificate made on the Mac that builds them, kept in a keychain of its own in `~/.t-shirt-signing` (or the folder in `T_SHIRT_SIGNING`), so that macOS knows every update as the same app and keeps the permissions it was given, such as Full Disk Access for importing Firefox's bookmarks. Without the certificate, `mac/package.sh` signs the app for this Mac only, and the release workflow stops. To make one:

```sh
mkdir -m 700 ~/.t-shirt-signing && cd ~/.t-shirt-signing && umask 077
openssl rand -base64 32 > password
openssl req -x509 -newkey rsa:3072 -nodes -keyout key.pem -out cert.pem -days 3650 \
    -subj "/CN=T-Shirt Code Signing" -addext "keyUsage=critical,digitalSignature" \
    -addext "extendedKeyUsage=critical,codeSigning"
openssl pkcs12 -export -inkey key.pem -in cert.pem -out id.p12 -passout pass:import -legacy
security create-keychain -p "$(cat password)" signing.keychain-db
security set-keychain-settings signing.keychain-db
security unlock-keychain -p "$(cat password)" signing.keychain-db
security import id.p12 -k signing.keychain-db -P import -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple: -s -k "$(cat password)" signing.keychain-db
rm key.pem id.p12
```

A new certificate makes macOS take the next release for a new app once, so keep this one.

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

## History

T-Shirt began on Servo, in a fork of its repository, and moved to WebKit because WebKit plays video, scrolls and handles today's sites better. Then it moved here, with the history of its own code. Its releases there were numbered 0.1.0 (1) to 0.1.0 (17); the numbers went on here up to 0.1.0 (19), before 1.0.0.

The code comes from that fork and keeps its license, the Mozilla Public License 2.0, in `LICENSE`.

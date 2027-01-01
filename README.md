<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/readme/title-dark.png">
    <img src="docs/readme/title-light.png" alt="t-shirt" width="420">
  </picture>
</p>

<p align="center">
  <b>A web browser for the Mac that keeps your pages in a <s>tree</s> tee, not a row of tabs.</b><br>
  <a href="https://trytshirt.app">trytshirt.app</a> · <a href="https://github.com/dpermuy/t-shirt/releases/latest">Download for Mac</a> · macOS 13 or later · Apple silicon · 6 MB
</p>

![A tour of T-Shirt in nine steps: pages become Tees in the sidebar; links open as subtees; notes sit beside pages and branches fold away; ⌘L drops in the address field; highlighted text is copied; ads are blocked and passwords filled in; the page fills the screen; Tees, bookmarks, passwords and themes sync to another Mac; and the window changes through themes and turns see-through](docs/readme/how-it-works.gif)

## How it works

Every page you open is a **Tee**, a row in the sidebar. Follow a link and the new page becomes a **subtee** under the one you came from, so the sidebar shows how you got everywhere. Group Tees into **projects**, add **folders** and **notes**, and close a whole line of reading in one go when you are done with it.

![T-Shirt with a trip planned in its sidebar: a project, its pages with the pages opened from them beneath, and a note, beside the Wikipedia article on Lisbon](docs/readme/hero.png)

Nothing in the sidebar is lost when you quit. Only the eight pages you used last stay loaded. The rest go to sleep, which frees all of their memory, and load again when you come back to them.

## Using T-Shirt

1. **Start somewhere.** Press ⌘T for a new Tee. The start page has a search box, your recent pages and your bookmarks.
2. **Follow links.** Each link opens as a subtee of the page it was on. A link to a page that is already in the branch takes you back to it instead of opening it twice. Sites that you use as apps, such as Gmail, Google Docs and Discord, keep their links in the same Tee. Change the list in Settings, or set it for one Tee with ⌘Y.
3. **Organise.** Drag Tees onto, between and out of each other. Make a project with ⌥⌘N and a note from the buttons above the sidebar. Lock a Tee to a site with ⇧⌘K, and it can't be closed by accident.
4. **Tidy up.** ⌘W closes a Tee and moves its subtees up a level. ⇧⌘W closes a whole branch. ⇧⌘T brings back what you closed, with everything under it.

| Shortcut | What it does |
|---|---|
| ⌘T | New Tee in the current project |
| ⌥⌘T / ⌥⇧⌘T | New subtee / new Tee beside this one |
| ⌘L / ⇧⌘L | Edit the address / edit the name |
| ⇧⌘↑ ⇧⌘↓ | Move between Tees |
| ⇧⌘← ⇧⌘→ | Fold a branch / unfold it |
| ⌥L | Fold every branch except this one |
| ⇧⌘B | Focus mode: show only this project |
| ⌘S | Show or hide the sidebar |
| ⌃⌘F | Full screen. Point at the left edge for the sidebar |
| ⌘D | Bookmark the page |
| ⇧⌘H / ⇧⌘J | History / downloads |
| ⌥⌘P | Passwords |
| ⇧⌘V | Paste without formatting |

Every shortcut can be changed in Settings.

## What it's good at

- **Your browsing keeps its shape.** A tree remembers which page led to which. Tabs only remember the order you opened them in.
- **Light on your Mac.** Pages are drawn by WebKit, the engine that comes with macOS. Everything around it is native AppKit and Rust, with no copy of a browser engine bundled inside. Pages that you haven't used for a while sleep.
- **Ads and trackers blocked by default,** using the EasyList and EasyPrivacy lists. You can turn blocking off for one site.
- **Passwords stay locked on your Mac.** They are encrypted together, with a key kept in your keychain.
  - The password manager opens with Touch ID or your Mac's password, and so does filling in a login.
  - When you click a login field, T-Shirt suggests the accounts it has for that site.
  - Copied passwords leave the clipboard after a minute.
  - Weak passwords, and passwords used on more than one site, are flagged.
  - They leave your Mac only if you switch them on in Sync, and are encrypted before that.
- **Safer by default.**
  - Sites are loaded over HTTPS when they support it. If one doesn't, you are warned before it loads.
  - Downloads are marked as coming from the internet, so macOS checks them before they open.
  - Sites ask before they use your camera or microphone.
  - Private windows keep nothing.
- **Notes beside your pages.** Notes support bold, italic, struck-out text, bullets and to-do lists, and live in the tree with the pages they belong to.
- **The same on all your Macs.** Log in under Settings, Sync, and choose what to sync: Tees, bookmarks, passwords, themes and settings. Everything is encrypted on your Mac before it is sent. Everything else works without an account.
- **Looks how you like it.** Pick one of 21 themes, or make your own and save them by name, and let the desktop show through.
- **Copies what you select.** Select text on a page or in a note, and it is on the clipboard. You can turn this off in Settings.
- **Brings your things with you.** Import bookmarks from Safari, Chrome, Firefox, Edge, Brave and Arc, and passwords exported from the Passwords app, Safari, Chrome or Firefox.

## An example: planning a trip

You are planning a week in Lisbon. You search for the city and open its Wikipedia page. That leads to Belém Tower, then Alfama, and from the trams article to a timetable. You also compare three hotels on two booking sites.

**In Chrome or Firefox** that is a dozen tabs in one row by lunchtime, mixed in with your email and everything else you had open. The tabs are in the order you opened them, which says nothing about why. Two of them are the same hotel. To get your Mac's memory back you either close them all and lose the trip, or save them into a bookmark folder you will never sort.

**In T-Shirt** the trip is a project, and each page sits under the page that led to it. The hotels are in one branch and the sights in another, and your packing list is a note right beside them. Your email lives in its own Tee that never fills up with subtees. At the end of the day you fold the project away, and its pages go to sleep and stop using memory. Next week the whole trip is still there, in the same shape, one click from where you left off.

## Speed and memory

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/stats-dark.svg">
  <img src="docs/readme/stats-light.svg" alt="Memory with the same 10 sites open: T-Shirt 1.84 GB, T-Shirt with no ad blocker and all pages awake 2.30 GB, Microsoft Edge 2.32 GB, Google Chrome 2.64 GB, Mozilla Firefox 4.78 GB. CPU time over the first 110 seconds: T-Shirt 50 s, T-Shirt with no ad blocker and all pages awake 62 s, Edge 73 s, Google Chrome 80 s, Mozilla Firefox 135 s. Size of the app: T-Shirt 10 MB, Mozilla Firefox 619 MB, Edge 874 MB, Google Chrome 1,478 MB.">
</picture>

We opened the same ten busy sites in each browser. T-Shirt as it ships:
- used **30% less memory than Chrome** and **62% less than Firefox**;
- used **38% less CPU time than Chrome** to load them;
- is less than 2% of the size of any of the others.

Part of that comes from the ad blocker, and from pages going to sleep. With both turned off (the second purple bar), T-Shirt used about the same memory as Edge, less than Chrome and half as much as Firefox. It still used the least CPU time.

<details>
<summary>How this was measured</summary>

- **Date and machine:** December 2026, on a MacBook with an M2 and 16 GB of memory, running macOS 27.2.
- **Browsers:** T-Shirt 1.3.0, Google Chrome 162 (the Canary build), Microsoft Edge 152 and Mozilla Firefox 163 (the Developer Edition build). These are the builds that were installed. Stable Chrome wasn't, and Safari was left out because it can't be started with an empty profile.
- **Setup:** each browser was started fresh, with a new, empty profile and no extensions. Each opened the same ten pages: Wikipedia, YouTube, The New York Times, GitHub, Reddit, Amazon, BBC News, The Verge, Apple and Stack Overflow.
- **Memory:** sampled 90, 100 and 110 seconds after launch, taking the middle value. It is the physical footprint, the number Activity Monitor shows.
  - It is added up over the app and every process macOS records it as responsible for.
  - For T-Shirt, those are WebKit's page, network and GPU processes. For the others, they are the browser's own helpers.
- **CPU time:** the total for the same processes at 110 seconds.
- **Runs:** each browser ran four or five times, taking turns with the others. The charts show the median.
- **Caveats:** results depend on what the sites showed at the time. T-Shirt's runs ranged from 1.4 GB to 2.8 GB, Chrome's from 2.4 GB to 2.9 GB.

</details>

## Privacy

T-Shirt needs no account. Without one it collects nothing about you, and sends nothing about your browsing anywhere. On its own it only contacts:
- GitHub, to check for updates;
- EasyList, for the ad blocker's lists.

Sync is optional, and off until you log in. T-Shirt then also contacts its sync server, which keeps your email address and an encrypted copy of what you chose to sync. The [privacy policy](site/privacy.html) says more.

Your Tees, history and settings are kept on your Mac in `~/Library/Application Support/T-Shirt`. Passwords and the names of their sites are kept there too, encrypted with a key that stays in your keychain. Tees, bookmarks and passwords are only synced if you switch each of them on.

---

## For developers

### Build the app

```sh
mac/package.sh
```

This creates `target/release/T-Shirt.app`. Pages are shown by the WebKit that comes with macOS, so the app has nothing else to bundle. You need the Xcode command line tools and [rustup](https://rustup.rs).

The app's own text uses ABC Areal Mono and ABC Areal Semi Mono (see `font` in `mac/src/ui.rs`). Their license allows them inside the app but not in this repository. So `mac/package.sh` copies them from the fonts of the Mac that builds the app, or from the folder in `T_SHIRT_FONTS`. Without them, the app uses the system font. The title at the top of this page is a picture of the text, not the font.

Set `T_SHIRT_DATA` to keep Tees, sign-ins and settings in a different folder, for example to try something without risking your own Tees. Cookies and other website data are kept by WebKit.

### Releases

A release is published when the version in `Cargo.toml` changes on `main`. It is tagged with that version, such as `v1.0.1`. Pushes that leave the version as it is release nothing. Versions count up like this:
- small changes: the last number, as in 1.0.1;
- larger changes and additions: the middle number, as in 1.1.0;
- major releases: the first number.

Releases are signed with a certificate made on the Mac that builds them. It is kept in a keychain of its own in `~/.t-shirt-signing`, or in the folder in `T_SHIRT_SIGNING`. That way macOS knows every update as the same app and keeps the permissions it was given, such as Full Disk Access for importing Firefox's bookmarks. Without the certificate, `mac/package.sh` signs the app for this Mac only, and the release workflow stops. To make one:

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

### Where things are

| Folder | Contents |
|---|---|
| `core` | The `linktree` crate: the tree, saving, undo, shortcuts, Markdown and the ad blocker's filter lists. It knows nothing about Macs or WebKit, so versions for Windows and Linux can use it as it is. |
| `mac` | The app. `app.rs` owns everything, `window.rs` is a browser window, `sidebar.rs` and `cell.rs` are its rows, `engine.rs` wraps `WKWebView`, `page_view.rs` holds it, and `delegate.rs` is what pages report. `updater.rs` installs new releases, which `core/src/update.rs` picks. |
| `server` | The sync server: a Supabase project's tables and rules, and the tests. See [server/README.md](server/README.md). |
| `site` | The website, which is published whenever it changes on `main`. `docs/readme/media.sh` draws its clips and the animation on this page. |
| `docs` | [How sync works](docs/specs/2026-12-27-account-sync-design.md) and protects what it carries, and the pictures on this page. |

`engine.rs` turns WebKit's delegate calls into `Event`s for `delegate.rs`. WebKit calls the app while it is busy, so `delegate.rs` puts its work off with `defer`, as explained in `mac/src/run_loop.rs`. When WebKit waits for an answer, such as to a dialog, it gets a `Reply`, which answers on its own if it is dropped.

Before each navigation, `delegate::prepare_page` gives the page its scripts and rules. `media.js` and `passwords.js` run in WebKit's world for the app's own scripts, where pages cannot see them. The ad blocker adds its content rule lists and scripts. Each Tee has a content controller of its own, so the ad blocker can be off on some sites.

### Test

```sh
cargo test -p linktree
cargo test -p t-shirt
```

To drive the real app, build it with `--features automation` and write commands to its standard input, such as `open https://example.com`, `key main+t` or `shot /tmp/picture.png`. All of them are in `mac/src/automation.rs`.

That build can also be attacked by a page that claims to be another site to get at its saved passwords:

```sh
cargo build -p t-shirt --features automation
mac/tests/attack_page.py target/debug/t-shirt
```

And `mac/tests/theme_restart.py target/debug/t-shirt` checks that a see-through theme keeps its colors when the app starts again.

### History

T-Shirt began on Servo, in a fork of its repository, and moved to WebKit because WebKit plays video, scrolls and handles today's sites better. Then it moved here, with the history of its own code. Its releases there were numbered 0.1.0 (1) to 0.1.0 (17); the numbers went on here up to 0.1.0 (19), before 1.0.0.

The code comes from that fork and keeps its license, the Mozilla Public License 2.0, in `LICENSE`.

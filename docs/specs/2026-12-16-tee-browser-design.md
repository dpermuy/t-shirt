# T-Shirt: a link-tree browser on Servo

Status: approved by the owner on 2026-12-16.

Items marked **(call)** were decided by the author of this document, not by the owner. They are open to correction.

## Intent

Build a Mac browser on this Servo fork that looks and works like [Horse](https://browser.horse/). Instead of tabs, a sidebar shows a tree of pages, and each clicked link nests under the page it came from.

It is for the owner's own daily use, and it is an experiment in making a better Rust browser. It should be beautiful, easy to use, lightweight and fast.

## Names

| In the product | In code | Horse's word |
|---|---|---|
| Tee: any row, together with everything under it | `LinkTree` (the whole), `Node` (a row) | Trail |
| Subtee, Side Tee **(call)** | child, sibling | Subtrail, Sidetrail |
| Project **(call)** | `Node` of kind `Project` | Trailhead |
| Folder, Note | same | same |
| T-Shirt, the working app name **(call)** | `t-shirt` binary | Horse |

The product never uses the word "Trail", or Horse's name, icon, artwork or text. "Trails" is Horse's registered trademark.

## Goals

1. Tees, Projects, Folders and Notes, saved automatically.
2. Horse's default keyboard shortcuts, with Tee shortcuts rebindable.
3. Markdown export by copy and by drag, plus Markdown import.
4. Several windows sharing one tree.
5. A native sidebar that looks like it belongs on a Mac.
6. Low memory use with large trees.
7. One self-contained `T-Shirt.app`. Servo, the sidebar and every library ship inside it, and nothing else needs installing.

## Non-goals

- Browser extensions, ad blocking and password managers.
- Windows and Linux apps. They get a separate interface later, on the same core.
- Sync, accounts, licensing, public distribution, signing and auto-update.
- Fixing websites that Servo itself cannot render.
- Built-in developer tools, so ⌘⇧I is not assigned.

## Anti-goals

The project has failed, even if every feature works, if:

- the sidebar stutters or feels like a web page;
- a crash or quit loses Tees;
- memory grows with the number of saved rows instead of the number of awake pages;
- local engine patches become so large that merging Servo updates is painful.

## Constraints

- Rust throughout. Apple frameworks are called through `objc2`, which the workspace already uses.
- `ports/servoshell` is left untouched, as a reference and to ease upstream merges.
- Engine changes under `components/` are small, separate commits that could be offered upstream.
- The core crate contains no Mac, interface or Servo types.

## Approaches considered

1. **Native Mac sidebar in Rust (chosen by the owner).** Real translucency, color emoji, system text editing and native drag-out, at little added weight. The sidebar must be written again for other systems.
2. **Extend servoshell's egui interface.** One interface for all systems and the quickest start, but it would not feel native. Translucency and drag-out need Mac code regardless.
3. **Render the sidebar as a web page in Servo.** Portable and easy to style, but the interface inherits engine bugs and costs more memory.

The owner chose 1, with a separate Windows and Linux interface built when needed.

## Structure

```
ports/tee/core   portable: tree, commands, undo, storage, Markdown, shortcuts, settings
ports/tee/mac    AppKit windows and sidebar, Servo hosting, menus, app bundle
components/      small engine patches
```

**Core.** The interface sends commands such as "open child", "move up" or "rename". The core applies each one and saves it. Every window then compares the new tree with the rows that it shows and changes only what is different. This is what keeps windows in step and makes the behavior testable without a screen.

**Mac app.** Each window has a sidebar view and a page view side by side. Servo draws only into the page view, using `WindowRenderingContext` with that view's handle. The app uses AppKit's own event loop instead of `winit` **(call)**, because menus, text fields and input methods then work normally. Milestone 0 tests this choice.

## Data

Each node has an id, parent, position, kind (Project, Page, Folder, Note), URL, page title, custom name, emoji, note text, locked flag, locked URL, link-behavior override and timestamps.

- Projects exist only at the top level. Other kinds can sit at the top level or under any node.
- Storage is SQLite in `~/Library/Application Support/T-Shirt/` **(call)**. Each command is one transaction. Note typing is saved after a short pause and on quit.
- The database has a schema version. Before a migration, the app copies the old file. If the database cannot be opened, the app keeps it, says so, and never overwrites it.
- Deleted branches stay in the database so undo works. Entries older than 30 days are removed **(call)**.
- Per-window state is separate: selected row, expanded rows, scroll position, sidebar width and visibility, and window frame. All of it is restored on launch.

## Look

```
┌──────────────────────────────┬──────────────────────────────┐
│ ● ● ●  ←  →    ▣  🗀  ▤  +  « │                              │
│ ⌄ FILM RESEARCH              │                              │
│   ⌄ G  new wave  Google Sch… │                              │
│      ·  🎥 New waves and old…│         page                 │
│      ·  🎥 Masculine Singular│                              │
│   › 🗀 Reading list          │                              │
│ ⌄ HOME                       │                              │
│   · ▤ Packing note           │                              │
│──────────────────────────────│                              │
│ Find / Downloads / History   │                              │
└──────────────────────────────┴──────────────────────────────┘
```

- The sidebar is translucent, runs the full window height and contains the window buttons. There is no title bar by default; a setting restores it.
- The top row has Back, Forward, New Project, New Folder, New Note, New Tee and Hide Sidebar.
- Projects show as small uppercase headers with no icon. Other rows show an arrow or dot, an icon, the name, then dimmer secondary text. A custom name comes first, followed by the page title.
- The icon is the emoji if set, otherwise the favicon. Clicking it opens the system emoji picker.
- Hovering a row shows +, ••• and ×. The selected row has a soft rounded highlight.
- Light and dark appearance follow the system. System font and system symbols are used throughout.
- Reference screenshots are in Horse's manual under "How does Horse work?" and "How to use Trailheads, Folders and Notes". Match the layout and feel, not the artwork.

## Behavior

### Opening pages

- Clicking a link to another page creates a child row, selects it and loads it there. The source page stays as it was.
- ⌘-click or middle-click creates the child in the background without selecting it.
- `target=_blank` and script-opened windows also become child rows, and keep their connection to the opener.
- These stay in the current row: form submissions, redirects, script navigation, reloads, same-page anchors and frames **(call)**.
- If the link's address is already in the same top-level Tee, the existing row is selected instead. Anchors are ignored when comparing **(call)**.
- ⌘Y switches the current row between branching and opening links in place.
- A site exclusion list in Settings always opens links in place. It accepts entries like `*.example.com` and starts with a few web apps.
- New rows go at the top of their parent. Pages opened from links go at the bottom, so reading order is kept **(call)**.

### What the page area shows

A page row shows its page. A Note shows a plain-text editor. A Project, Folder or blank row shows an empty tinted area.

### Addresses

There is no address bar. A new row opens with an inline field that accepts an address or a search. Double-clicking a page row, or ⌘L, edits its address in place. Google is the default search engine, with Bing, Brave, DuckDuckGo, Kagi and Startpage also offered. `javascript:` addresses are rejected when typed or imported.

### Back and Forward

They move through the row's own history. When there is none left, Back selects the parent row, and Forward returns to the child just left **(call)**.

### Deleting

- ⌘W on an expanded row deletes that row only, and its children move up to take its place **(call)**.
- ⌘W on a collapsed row deletes the whole branch after a confirmation that shows the count.
- ⌘⇧W always deletes the branch, with the same confirmation when it holds more than one row.
- ⌘⇧T restores the last deletion with its children and position, and can be repeated.
- A locked row cannot be deleted. Delete puts it to sleep instead, and a branch containing one is not deleted; the app says why. If the page moves away from its locked address, the row offers a way back.
- Closing a window deletes nothing. Closing the last one leaves the app running, as Mac apps do.

### Selecting and moving

⌘-click and Shift-click select several rows. Rows can be dragged onto, between and out of others, and moved by shortcut. Right-clicking a selection offers delete, copy as Markdown, and new folder from selection. A row cannot be moved into itself, and a Project cannot be nested.

### Focus mode

⌘⇧B hides every row except the current top-level Tee **(call)**.

### Windows

Every window shows the same tree. Each has its own selection, expansion and loaded pages, so two windows can show the same row independently. The row's saved address and title follow whichever window navigated last **(call)**.

### Sleeping pages

Rows load only when selected. At most eight pages stay awake beyond those visible in windows **(call)**; the least recently used sleeps first. Pages that Servo reports as playing media are skipped. Waking reloads the saved address, so back history, scroll position and unsent form text can be lost. The limit is a setting.

### Web dialogs and sign-ins

- All windows share one Servo instance and one profile. Cookies and site data are kept in the app's support folder, so sign-ins last between launches.
- Anything Servo asks the app to show uses native Mac controls: right-click menus, dropdowns, alerts, file and color pickers, sign-in prompts and permission requests. Permission requests default to deny.

### Where pages may lead

Pages from the internet cannot open files on the Mac, `data:` addresses or internal pages. Links for other apps, such as `mailto:`, open after the user agrees.

### Page failures

If a page crashes, the row stays and the page area offers Reload. Certificate and network errors use Servo's own error pages.

## Shortcuts

Tee shortcuts are rebindable in Settings, which warns about conflicts. All commands also appear in the menus.

| Shortcut | Action |
|---|---|
| ⌘⌥N | New Project |
| ⌘T | New Subtee in the current Project (top level if there is none) |
| ⌘⌥T / ⌘⌥⇧T | New Subtee / New Side Tee |
| ⌘⇧D | Duplicate |
| ⌘⇧C | Copy link |
| ⌘L / ⌘⇧L | Edit link / Edit name |
| ⌘⇧K | Lock or unlock |
| ⌘W / ⌘⇧W / ⌘⇧T | Delete / Delete with Subtees / Undo delete |
| ⌥L | Collapse everything except the current Tee |
| ⌘⇧← / ⌘⇧→ | Collapse or select parent / Expand or select child |
| ⌘⇧↑ / ⌘⇧↓ | Select row above / below |
| ⌘⇧⌥ + arrows | Move left, right, up, down |
| ⌘Y | Toggle link behavior |
| ⌘S | Toggle sidebar |
| ⌘⇧H / ⌘⇧J | Toggle History / Downloads |
| ⌘⇧B | Toggle focus mode |
| ⌘F / ⌘⇧F | Find / Toggle find |
| ⌘G / ⌘⇧G | Find next / previous |
| ⌘, | Settings |
| ⌘0 / ⌘= / ⌘- | Actual size / Zoom in / Zoom out |
| ⌘[ / ⌘] | Back / Forward |
| ⌘R / ⌘⇧R | Reload / Force reload |
| ⌘N / ⌃⌘F / ⌘Q | New window / Full screen / Quit |

App shortcuts win over web pages. In a web text field, ⌘⇧← and ⌘⇧→ therefore no longer select to the line edge. This matches Horse, and rebinding is the way out.

## Markdown

Export works by File > Copy Tee as Markdown, the right-click menu, and dragging rows out of the window. A drag supplies both plain text and a `.md` file, so it works in text editors and in Finder.

```markdown
# Film research

- [🎥 New wave](https://example.com/a)
  - [Masculine Singular](https://example.com/b)
- Reading list
  - [A history](https://example.com/c)
- 📝 Packing note
  > First line
  > Second line
```

- Projects are headings, Folders are plain list items, and pages are links. Notes begin with 📝 and are followed by quoted text.
- A line (`---`) ends a Project when something that does not belong to it follows.
- Order and nesting are kept. Custom names win over page titles. Special characters are escaped.
- Exporting and importing again must give the same tree, names, emoji, addresses and note text.

File > Import Tees opens an editor with text on the left and a live preview on the right. A first-level heading becomes a Project, deeper headings become Folders, indented lists become nesting, and bare addresses become pages. Text that fits nothing becomes a Note, so nothing is dropped silently. Imports land at the top of the sidebar.

## Sidebar panels

- **Find** searches the current page and remembers its term between pages. The first version uses a script to count matches and select the current one **(call)**. It searches the main page only, not frames. Highlighting every match is a later engine change.
- **Downloads** go to the system Downloads folder under a safe, unique name. The panel shows progress, remove, clear list and open folder. Files are never opened automatically and are marked as downloaded from the internet, so macOS checks them.
- **History** is a dated list of visits that can be reopened or cleared.

## Engine changes

1. **Say where a navigation came from.** `NavigationRequest` gives the app only a URL. Add its source (link, form, script, reload or history), whether it is for the top-level page, the mouse button and modifier keys, and the referrer. Link clicks are created in `components/script/dom/html/links/relations.rs`, form submissions in `htmlformelement.rs`, and script navigation in `location.rs`. The request reaches the app through `constellation.rs` and `servo.rs`. The child row must load with the correct referrer under the page's policy.
2. **Downloads.** When `servoparser/mod.rs` meets content it cannot show, it prints "Unknown content type". Hand the response to the app instead, along with responses marked as attachments and links with a `download` attribute. The response already in progress must be reused, not requested again.
3. **Small additions made while building.** A `WebView` can start with a full request, so that a new row keeps its referrer. Cookies can be saved while Servo runs, so that a crash does not sign the user out. Dropdown menus no longer close at the moment that they get the focus, which was a bug in Servo.
4. **Media.** Added later, with audio and video (`2026-12-17-tee-media-design.md`). A media session action goes to the `WebView` that it is sent to, not to the page that played last anywhere. The media backend starts when a page first needs it instead of when Servo starts, which saves about 20 MB while nothing plays.
5. **Media Source Extensions.** Added for YouTube (`2026-12-19-tee-media-source-design.md`). `MediaSource`, `SourceBuffer` and `SourceBufferList` in script, behind the `dom_media_source_enabled` preference, with backend-neutral traits in `servo-media-player` and an implementation on GStreamer's MSE library. The app ships that library rebuilt with a fix for a deadlock.

## Milestones

Each ends with something the owner can run, and each gets its own plan.

0. **Window proof.** One window with a native translucent sidebar beside a live Servo page. It must resize smoothly, scroll, take clicks and typing in both halves, accept an accented character through an input method, and open a second window. If this fails, stop and return to the owner before building more.
1. **Usable browser.** Core tree, saving, link branching, inline address field, Back and Forward, sleeping pages, lasting sign-ins, web dialogs.
2. **Full Tees.** Projects, Folders, emoji, drag and drop, multi-select, undo, locking, all Tee shortcuts, several windows.
3. **Notes and Markdown.** Notes, copy, drag-out and import.
4. **Panels and settings.** Find, Downloads, History, Focus mode, rebinding, search engine, exclusions.
5. **Polish.** Accessibility, appearance, app bundle, opening links from other apps so it can be the default browser **(call)**, and performance against the targets below.

## Quality

Targets, to be checked on the owner's Mac with an optimized build **(call)**:

- The saved sidebar appears within half a second of launch, before any page loads.
- A 5,000-row tree scrolls without dropped frames.
- Memory with 5,000 sleeping rows is within 50 MB of memory with ten.
- With a still page, processor use is close to zero.
- Overhead against servoshell showing the same page is measured and recorded at every milestone.

Testing:

- Core: unit tests for every command, undo, storage recovery and migration. Generated random trees test that Markdown survives a round trip.
- Engine: tests beside the existing ones in `components/servo/tests` for each navigation source and for downloads.
- Mac app: a short manual checklist per milestone. The sidebar must work with VoiceOver and the keyboard alone.

## Left to the builder

Module layout, database schema, exact spacing and colors, the starting exclusion list, the sidebar control used (`NSOutlineView` is the expected choice), and the contents of error messages.

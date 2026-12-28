# Account Sync, Stage 1, Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Settings and themes stay the same on all of a person's Macs, after logging in with an emailed code and one sync password, encrypted so that the server cannot read them.

**Architecture:** `core` holds everything that can be tested without a Mac or a network: keys, turning settings into items, tracking changes and merging. `mac` holds the network, keychain, timers and the Sync tab. The library stays on the main thread; a worker thread fetches and sends, and hands plain data back. The server is Supabase: three tables, and SQL functions that do all the writing.

**Tech Stack:** Rust, rusqlite, objc2, `NSURLSession`; Supabase (PostgreSQL, Auth, one Edge Function); Deno with PGlite for server tests.

**Spec:** [docs/specs/2026-12-27-account-sync-design.md](../specs/2026-12-27-account-sync-design.md)

## Global Constraints

- Argon2id: 64 MiB, 3 passes, 4 lanes, 16-byte salt. Accept stored settings only from 19 MiB and 2 passes up to 1 GiB, 10 passes and 16 lanes.
- Encryption: AES-256-GCM, new random nonce for each write. Records are padded to the next multiple of 256 bytes.
- Sync password: at least 12 characters and a `zxcvbn` score of 3 or more.
- Limits: 64 KB per record, 2,000 records and 2 MB per account, 100 records per call, 60 writes a minute.
- Starting over without the write key takes 7 days.
- Never log, print or pass as a command argument: password, email code, recovery code, keys, tokens. Types that hold them do not derive `Debug`.
- Nothing syncs, and no request is made, before **Start Syncing** is pressed, apart from those needed to log in and unlock.
- Sync is hidden unless `SyncPreview` is on. Automation builds always show it.
- New crates go in `[workspace.dependencies]`: `argon2 = "0.5"`, `hkdf = "0.12"`, `hmac = "0.12"`, `sha2 = "0.10"`, `unicode-normalization = "0.1"`, `zeroize = "1"`, `zxcvbn = "3"`. Check that each builds with Rust 1.89.
- Style: operators at the end of the line, `match` on a bool, doc comments in full sentences. Format by hand; do not run `cargo fmt`.
- Mac test builds need `CARGO_PROFILE_DEV_DEBUG_ASSERTIONS=false`. Always set `T_SHIRT_DATA` to a scratch folder. Never touch the owner's library or keychain items.
- Work on the branch `sync-design`. Commit locally after each task; do not push. Commit messages end with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.

## Review Focus

1. A setting changed while a sync is running is still sent afterwards, and is not overwritten by what that sync fetched. (Task 5)
2. Two Macs create the same new account at the same moment: the second is asked for the existing sync password and does not replace the keys. (Tasks 1 and 7)
3. The settings are closed, or T-Shirt quits, halfway through logging in: the Mac is logged out, and nothing was sent. (Task 8)
4. macOS refuses the keychain item after an update: the tab says "Unlock sync", changes wait, and T-Shirt does not ask again and again. (Task 7)
5. An email address with spaces or capitals, and a code pasted as `123 456`, are accepted. (Task 6)

## Files

| File | Responsibility |
|---|---|
| `server/supabase/migrations/0001_sync.sql` | Tables, access rules and functions |
| `server/supabase/functions/delete-account/index.ts` | Deletes a login |
| `server/test/database.ts`, `sync_test.ts`, `pretend_server.ts` | Server tests, and a pretend Supabase for testing the app |
| `core/src/sync/mod.rs` | Shared types: `Item`, `Edit`, `Category`, `Choices` |
| `core/src/sync/keys.rs` | Keys, wrapping, sealing |
| `core/src/sync/secrets.rs`, `words.txt` | Password rules, suggested passwords, recovery codes |
| `core/src/sync/items.rs` | Settings to items and back |
| `core/src/sync/merge.rs` | Receiving, sending, joining |
| `core/src/sync/server.rs` | The `Server` trait, and one in memory for tests |
| `mac/src/sync.rs` | State, keychain, timers, worker |
| `mac/src/sync/network.rs` | Requests to Supabase |
| `mac/src/sync_settings.rs` | The Sync tab |

`mac/src/settings.rs` is already long, so the tab gets a file of its own next to it.

---

### Task 1: The server's tables and rules

**Files:**
- Create: `server/supabase/migrations/0001_sync.sql`, `server/test/database.ts`, `server/test/sync_test.ts`, `server/deno.json`

**Interfaces:**
- Produces tables `accounts`, `records`, `limits` as in the spec. Binary values are `text`: keys in hex, sealed data in base64.
- Produces functions, which all return `jsonb`, take the user from `auth.uid()`, and are `security definer` with `set search_path = ''`:
  - `create_account(write_key, password_salt, password_settings jsonb, key_by_password, key_by_recovery)`
  - `put_records(write_key, key_generation int, records jsonb)`, with records `[{name, based_on, sealed}]`, returning `{"stored": [{name, revision}], "refused": [{name, revision, key_generation, sealed}]}`
  - `change_keys(write_key, password_salt, password_settings, key_by_password, key_by_recovery)`, where null keeps the current value
  - `replace_everything(write_key, new_write_key, based_on int, password_salt, password_settings, key_by_password, key_by_recovery, records)`, which raises the generation by 1
  - `check_write_key(write_key)`, `request_start_over()`, `cancel_start_over(write_key)`, `finish_start_over()`
- Errors are raised with one of these messages: `no_account`, `exists`, `wrong_key`, `old_generation`, `changed`, `too_large`, `full`, `too_many`, `too_early`.
- `database.ts` produces `open(): Promise<Database>` with `as(user: string | null, sql, parameters)`, which runs as that user in the role `authenticated` or `anon`. It creates stand-ins for `auth.users`, `auth.uid()` and the roles, then runs the migration unchanged.

- [ ] **Step 1: Write the failing tests** in `sync_test.ts`, each on a fresh database with users A and B:
  - `reads_only_own_rows`: A sees 1 account and own records, `anon` sees an error or none; selecting `write_key_hash` is refused.
  - `writes_only_through_functions`: insert, update and delete on each table are refused for A.
  - `second_create_is_refused`: a second `create_account` raises `exists` and leaves `key_by_password` as it was.
  - `needs_the_write_key`: `put_records`, `change_keys`, `replace_everything`, `cancel_start_over` with a wrong key raise `wrong_key`.
  - `counts_revisions`: storing 3 records gives revisions 1, 2, 3 and `accounts.revision` 3.
  - `refuses_an_old_base`: a write with `based_on` 0 on a record at revision 1 is in `refused` with the current sealed text, while other records of the call are stored.
  - `keeps_limits`: a sealed text over 64 KB raises `too_large`; 101 records in a call `too_large`; record 2,001 `full`; over 2 MB in all `full`; write 61 within a minute `too_many`.
  - `replaces_everything`: old records are gone, generation is 2, the old write key raises `wrong_key`, a stale `based_on` raises `changed` and changes nothing, `put_records` with generation 1 raises `old_generation`.
  - `starts_over_after_a_week`: `finish_start_over` raises `too_early` right after the request, and works once `start_over_at` is set 7 days back; `cancel_start_over` clears it; A cannot start over B.
  - `deleting_the_user_deletes_the_rows`.
- [ ] **Step 2: Run them.** `deno test -A server/test/sync_test.ts`. Expected: FAIL, the migration is missing.
- [ ] **Step 3: Write the migration.** Lock the account's row with `for update` before reading `revision`. Give each stored record its own revision. Compare `encode(sha256(decode(write_key, 'hex')), 'hex')` with the stored hash. Revoke everything on the tables from `anon` and `authenticated`, then grant `select` on every column but `write_key_hash`. Revoke `execute` on all functions from `public` and `anon`, and grant it to `authenticated`. The rows reference `auth.users` with `on delete cascade`.
- [ ] **Step 4: Run them.** Expected: all pass.
- [ ] **Step 5: Commit** `Add the tables and rules of the sync server`.

### Task 2: Keys

**Files:**
- Create: `core/src/sync/mod.rs`, `core/src/sync/keys.rs`
- Modify: `Cargo.toml`, `core/Cargo.toml`, `core/src/lib.rs`

**Interfaces:**
- Produces:
  - `type Random<'a> = &'a mut dyn FnMut(&mut [u8])`, so that `core` needs no source of randomness and tests can repeat
  - `struct Item { pub kind: String, pub id: String }` (ordered, hashable)
  - `struct Edit { pub time: i64, pub device: String, pub value: Option<serde_json::Value> }`, with time in milliseconds and no value for a deletion
  - `struct Owner { pub user: String, pub generation: u32 }`
  - `struct PasswordSettings { pub memory_kib: u32, pub passes: u32, pub lanes: u32 }`
  - `struct PasswordWrap { pub salt: String, pub settings: PasswordSettings, pub key: String }`
  - `enum KeyError { WrongSecret, RefusedSettings, Unreadable }`
  - `struct SyncKey`, wiped when dropped, with:
    - `fn new(random: Random) -> SyncKey`
    - `fn from_bytes([u8; 32]) -> SyncKey`, `fn bytes(&self) -> &[u8; 32]`
    - `fn wrap_with_password(&self, password: &str, owner: &Owner, random: Random) -> PasswordWrap`
    - `fn from_password(password: &str, owner: &Owner, wrap: &PasswordWrap) -> Result<SyncKey, KeyError>`
    - `fn wrap_with_recovery(&self, code: &[u8; 16], owner: &Owner, random: Random) -> String`
    - `fn from_recovery(code: &[u8; 16], owner: &Owner, wrapped: &str) -> Result<SyncKey, KeyError>`
    - `fn name_of(&self, item: &Item) -> String`
    - `fn seal(&self, owner: &Owner, item: &Item, edit: &Edit, random: Random) -> String`
    - `fn open(&self, owner: &Owner, name: &str, sealed: &str) -> Result<(Item, Edit), KeyError>`
    - `fn write_key(&self) -> String` in hex
    - `fn seal_session(&self, token: &str, random: Random) -> String`, `fn open_session(&self, sealed: &str) -> Result<String, KeyError>`
- HKDF labels: `t-shirt sync v1 record`, `… name`, `… write`, `… session`, `… recovery`.
- Authenticated with each record: `v1`, user, generation and name, each with its length in front.

- [ ] **Step 1: Write the failing tests** in `keys.rs`:
  - `matches_published_vectors`: Argon2id from RFC 9106, section 5.3, and HKDF-SHA256 from RFC 5869, case 1, through the same crate calls the code uses.
  - `unlocks_with_password_and_recovery`: both give back the same 32 bytes; a wrong password and a wrong code give `WrongSecret`.
  - `reads_accents_from_any_keyboard`: a wrap made with `"caf\u{e9} au lait 12"` opens with `"cafe\u{301} au lait 12"`.
  - `refuses_weak_or_huge_settings`: 1 MiB, 1 pass, 2 GiB and 11 passes give `RefusedSettings` before any hashing.
  - `opens_only_the_right_record`: `open` fails with `WrongSecret` for another name, user, generation or key, and for a changed last character.
  - `refuses_a_name_that_is_not_the_items`: a record sealed for one item but stored under the name of another is refused.
  - `hides_length`: sealing a value of 1 and of 100 characters gives texts of the same length.
  - `never_repeats`: sealing the same edit twice gives different texts; `name_of` gives the same one.
- [ ] **Step 2: Run** `cargo test -p linktree sync::keys`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** Share the AES-GCM call with `core/src/vault.rs` only if its format, and so everyone's saved passwords, stays exactly as it is.
- [ ] **Step 4: Run it.** Expected: PASS. Also run `cargo test -p linktree vault`. Expected: PASS, unchanged.
- [ ] **Step 5: Commit** `Add the keys that sync encrypts with`.

### Task 3: Passwords and recovery codes

**Files:**
- Create: `core/src/sync/secrets.rs`, `core/src/sync/words.txt`

**Interfaces:**
- Produces: `fn password_problem(password: &str, email: &str) -> Option<&'static str>`, `fn suggest_password(random: Random) -> String`, `fn new_recovery_code(random: Random) -> [u8; 16]`, `fn show_recovery_code(&[u8; 16]) -> String`, `fn read_recovery_code(&str) -> Option<[u8; 16]>`.
- `words.txt` is the EFF's long list of 7,776 words, with its source and license (CC BY 3.0) in the module's comment and in the README's list of licenses if there is one.

- [ ] **Step 1: Write the failing tests:**
  - `judges_passwords`: `"short"` gives `"Use at least 12 characters."`; `"passwordpassword"`, `"123456789012"` and one made from the email give `"This is easy to guess. Try adding unrelated words."`; `"plum orbit canyon velvet"` gives `None`.
  - `suggests_five_words`: 5 words joined by `-`, every one in the list, passes `password_problem`, and 1,000 suggestions never read past the list.
  - `reads_codes_as_people_type_them`: `show` gives 26 characters in groups of 5 joined by `-`, without `I`, `L`, `O` or `U`; `read` accepts lower case, spaces, `O` for `0`, and `I` or `L` for `1`; a code one character short gives `None`.
- [ ] **Step 2: Run** `cargo test -p linktree sync::secrets`. Expected: FAIL.
- [ ] **Step 3: Implement.** Pick words by rejecting random numbers past the last multiple of 7,776, so that every word is as likely.
- [ ] **Step 4: Run it.** Expected: PASS.
- [ ] **Step 5: Commit** `Add rules for sync passwords and recovery codes`.

### Task 4: Settings as items

**Files:**
- Create: `core/src/sync/items.rs`
- Modify: `core/src/theme.rs` (`SavedTheme`), `core/src/settings.rs` (`save_theme`), `core/src/library.rs` (IDs for old themes), `mac/src/settings.rs` (call to `save_theme`)

**Interfaces:**
- Produces:
  - `SavedTheme` gets `pub id: String`: 12 hex digits of milliseconds and 20 random ones. `save_theme(&mut self, name: &str, colors: Colors, id: String) -> String`. `Library::open` gives an ID to each theme without one, in order, and saves.
  - `enum Category { Settings, Themes, Shortcuts, Sites }` and `struct Choices { pub settings: bool, pub themes: bool, pub shortcuts: bool, pub sites: bool }`, with `fn has(&self, Category) -> bool` and `Default` all `true`
  - `fn category(item: &Item) -> Option<Category>`, `None` for kinds this version does not know
  - `fn items(settings: &Settings) -> BTreeMap<Item, Value>`
  - `fn apply(settings: &mut Settings, all: &BTreeMap<Item, Value>, category: Category)`, which sets everything of a category from the items
- Kinds: `setting` (by field name), `theme` (by ID), `look` (`chosen`, `custom`, `transparency`, `see_through_pages`), `shortcut` (by command), `link_site`, `ad_site` (by site).
- `look/chosen` is `{"built_in": "Blake"}`, `{"saved": "<id>"}` or `"custom"`.

- [ ] **Step 1: Write the failing tests:**
  - `goes_there_and_back`: for settings with every field changed, applying `items(a)` for all categories to a default `Settings` gives `a`, except `awake_pages`, `welcomed`, `save_passwords` and `never_save_passwords`.
  - `leaves_other_categories_alone`: applying `Themes` changes no shortcut, setting or site.
  - `knows_every_setting`: serialize `Settings` and check that every field is either covered by an item or in a list of names left out on purpose, so that a new setting cannot be forgotten.
  - `settles_equal_names`: two themes named `Night` become `Night` for the lower ID and `Night 2`, whatever order they come in; when the first is gone, the other is `Night` again.
  - `keeps_the_theme_when_its_colors_are_missing`: `chosen` with an unknown ID leaves the current theme.
  - `ignores_bad_values`: a transparency of 900 is kept within `MOST_TRANSPARENT`; a color `"red"`, a number for a name and an unknown setting are skipped without an error.
  - `gives_old_themes_ids`: a library saved without IDs opens with different ones, in the same order, and has the same ones when opened again.
- [ ] **Step 2: Run** `cargo test -p linktree`. Expected: FAIL.
- [ ] **Step 3: Implement.** Themes are always rebuilt from the items, sorted by ID, with names settled last. That way the names depend only on the items and not on the order they came in.
- [ ] **Step 4: Run it**, and `cargo test -p t-shirt`. Expected: PASS.
- [ ] **Step 5: Commit** `Split settings and themes into items that can sync`.

### Task 5: Tracking and merging

**Files:**
- Create: `core/src/sync/merge.rs`, `core/src/sync/server.rs`
- Modify: `core/src/store.rs` (schema 2), `core/src/library.rs`

**Interfaces:**
- Consumes: Tasks 2 and 4.
- Produces table `sync_items (kind, id, value, time, device, based_on, is_changed, primary key (kind, id))`.
- Produces in `server.rs`:
  - `struct Account { owner: Owner, revision: i64, wrap: PasswordWrap, key_by_recovery: Option<String>, start_over_at: Option<i64> }`
  - `struct Sealed { name: String, revision: i64, generation: u32, sealed: String }`, `struct Outgoing { name: String, based_on: i64, sealed: String }`
  - `struct Sent { stored: Vec<(String, i64)>, refused: Vec<Sealed> }`
  - `enum ServerError { Offline, Unavailable, LoggedOut, WrongKey, OldGeneration, Changed, Exists, Full, TooLarge, TooMany, TooEarly, NoAccount, Unexpected }`
  - `trait Server: Send`, whose methods return `Result<_, ServerError>`: `now(&self) -> i64`, `account(&self) -> Option<Account>`, `records_after(&self, revision: i64) -> Vec<Sealed>`, `create(&self, …)`, `put(&self, write_key: &str, generation: u32, records: Vec<Outgoing>) -> Sent`, `change_keys(&self, …)`, `replace(&self, …)`, `request_start_over`, `cancel_start_over`, `finish_start_over`, `delete_account`. The arguments shown as `…` are those of the SQL functions in Task 1.
  - `struct MemoryServer`, for tests, with the same rules
- Produces in `merge.rs`:
  - `struct SyncState { user, email, device: String, generation: u32, fetched: i64, highest: i64, choices: Choices, session: String, last_synced: Option<i64> }`, kept under the key `sync`
  - `struct Fetched { revision: i64, server_time: i64, edits: Vec<(Item, Edit, i64)>, damaged: usize }`
  - `struct Change { item: Item, edit: Edit, based_on: i64 }`
  - `enum Stop { OlderServer, NewKeys, Server(ServerError) }`
  - `fn fetch(server: &dyn Server, key: &SyncKey, state: &SyncState) -> Result<Fetched, Stop>` and `fn send(server: &dyn Server, key: &SyncKey, owner: &Owner, changes: &[Change], random: Random) -> Result<SentChanges, Stop>`, both for the worker
  - On `Library`, for the main thread: `join(&mut self, state: SyncState, now: i64)`, `receive(&mut self, fetched: Fetched) -> Vec<Change>`, `sent(&mut self, sent: SentChanges)`, `choose(&mut self, choices: Choices)`, `leave(&mut self)`, `undo_join(&mut self)`, `sync_state(&self) -> Option<SyncState>`
- `Library::set_settings` compares `items` before and after and marks what differs, in the transaction that saves the settings. Without an account it does what it does now.

Rules that the tests pin:
- The time of an edit is the larger of now and the previous edit's time plus 1. A fetched time more than a day past `server_time` counts as `server_time`.
- The later edit wins, then the higher device.
- When joining, every local item is marked as changed with time 0. An item with time 0 that was never sent always loses to the account's. A joining theme with the same name and colors as one in the account is dropped, and `chosen` follows.
- `sent` clears the mark only if the edit still has the time that was sent.
- `choose` forgets the tracked items of a category that goes off. For one that goes on, it joins that category again and sets `fetched` to 0. `highest` never goes down.
- A sync makes at most 3 rounds of sending. What is refused after that waits for the next.

- [ ] **Step 1: Write the failing tests** with `MemoryServer` and libraries in memory:
  - `second_mac_gets_everything`, `joining_keeps_both_macs_themes`, `joining_does_not_double_a_theme`, `undo_brings_settings_back`, checking also that `undo_join` leaves the server as it was.
  - `changes_made_during_a_sync_are_kept`: change the search engine between `fetch` and `receive`, and again between `send` and `sent`; both reach the second Mac. (Review Focus 1)
  - `slow_clock_does_not_undo`: a Mac whose clock is a year behind changes a setting last, and its value wins.
  - `fast_clock_does_not_stick`: after an edit dated a year ahead, an ordinary later edit wins.
  - `deletes_stay_deleted`: a theme deleted on one Mac while another is offline does not come back, unless the other edited it later.
  - `choices_are_for_one_mac`: with `sites` off on B, A's sites do not arrive and B's are not sent; themes do. On again, both lists are combined.
  - `stops_when_the_server_is_older`, `stops_when_keys_changed`, `skips_a_damaged_record`, checking that the damaged one is not overwritten.
  - `keeps_items_of_newer_versions`: a record of kind `future` survives a full sync.
  - `does_nothing_without_an_account`: `sync_items` stays empty.
  - `upgrades_the_library`: a file of schema 1 opens with its Tees and settings, and a `version-1.backup` exists.
  - quickcheck `macs_end_up_the_same`: three libraries, up to 40 random steps (edit, delete, rename, choose theme, sync, go offline, join); after every Mac syncs three times, `items` are equal, and every theme that nobody deleted is there.
- [ ] **Step 2: Run** `cargo test -p linktree sync::merge`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `QUICKCHECK_TESTS=2000 cargo test -p linktree`. Expected: PASS.
- [ ] **Step 5: Commit** `Track changes to settings and merge them between Macs`.

### Task 6: Talking to the server

**Files:**
- Create: `mac/src/sync/network.rs`, `server/test/pretend_server.ts`, `server/supabase/functions/delete-account/index.ts`
- Modify: `mac/src/main.rs`

**Interfaces:**
- Consumes: `Server`, `ServerError` from Task 5.
- Produces:
  - `struct Project { pub url: String, pub key: String }` with `fn project() -> Option<Project>`: constants in this file, empty until Task 10. Automation builds read `T_SHIRT_SYNC_URL` and `T_SHIRT_SYNC_KEY` instead, and only they may use `http`, and only to `127.0.0.1`.
  - `fn clean_email(&str) -> Option<String>`, `fn clean_code(&str) -> Option<String>`
  - `fn send_code(&Project, email: &str) -> Result<(), LoginError>`, `fn log_in(&Project, email: &str, code: &str) -> Result<Session, LoginError>`, `fn renew(&Project, refresh: &str) -> Result<Session, LoginError>`, `fn log_out(&Project, &Session, others_only: bool)`
  - `enum LoginError { Offline, Unavailable, WrongCode, TooManyCodes, LoggedOut }`
  - `struct Session { pub user: String, pub email: String, pub access: String, pub refresh: String, pub expires: i64 }`
  - `struct Supabase`, which implements `Server`
- `pretend_server.ts` listens on a free port of `127.0.0.1`, prints it, and answers `/auth/v1/otp`, `/verify`, `/token`, `/logout`, `/rest/v1/accounts`, `/rest/v1/records`, `/rest/v1/rpc/*` and `/functions/v1/delete-account`, using the database of Task 1. The code is always `123456`. Commands on its standard input: `offline`, `online`, `expire` (ends all sessions), `rewind` (goes back to an older copy), `dump`.

- [ ] **Step 1: Write the failing tests** in `network.rs`:
  - `cleans_what_people_type`: `" Ana@Example.COM "` gives `ana@example.com`; `ana@`, `ana example.com` and an empty text give `None`; `"123 456"` and `"123-456"` give `123456`; `12345` and `12345a` give `None`. (Review Focus 5)
  - `reads_answers`: pure functions that turn status and body into results: 401 is `LoggedOut`, 429 `TooMany`, 540 and 5xx `Unavailable`, each error message of Task 1 its own `ServerError`, HTML with status 200 `Unexpected`.
  - `fetches_in_pages`: the request asks for `revision=gt.N`, in order, at most 500 at a time, until a page is not full.
- [ ] **Step 2: Run** `cargo test -p t-shirt sync::network`. Expected: FAIL.
- [ ] **Step 3: Implement.** Use an ephemeral `NSURLSession` without cookies or cache, with a limit of 30 seconds, that refuses redirects to another host. Requests wait on the worker thread, never on the main one. Take the server's time from the `Date` header. `delete-account` reads the user from the token, calls `check_write_key` as that user, and only then uses the service key from its environment.
- [ ] **Step 4: Run it.** Expected: PASS. Then, against the pretend server, an `#[ignore]`d test `talks_to_the_pretend_server` logs in, creates an account, puts, fetches, changes keys and deletes the account. Run it with `-- --ignored`. Expected: PASS.
- [ ] **Step 5: Commit** `Add the requests that sync makes`.

### Task 7: Syncing in the app

**Files:**
- Create: `mac/src/sync.rs`
- Modify: `mac/src/app.rs` (`change_settings`, start), `mac/src/automation.rs`, `mac/src/main.rs`

**Interfaces:**
- Consumes: Tasks 5 and 6.
- Produces, all on the main thread:
  - `enum Status { Off, Syncing, Synced(i64), Paused, Waiting, Unreachable, LogInAgain, Locked, NewPassword, OlderServer, Full, Damaged }`, `fn status() -> Status`
  - `fn start(app: &App)`, `fn changed(app: &App)`, `fn sync_now(app: &App)`
  - `fn is_available() -> bool`: a project is set, and `SyncPreview` is on or this is an automation build
  - Steps of logging in, each calling back on the main thread: `fn send_code(email, done)`, `fn log_in(email, code, done: impl FnOnce(&App, Result<LoggedIn, LoginError>))` with `enum LoggedIn { New, Existing }`, `fn create(password, done)`, `fn unlock(password, done)`, `fn unlock_with_recovery(code, done)`, `fn begin(app, choices: Choices)`, `fn cancel()`
  - `fn choose(app, Choices)`, `fn change_password`, `fn new_recovery_code`, `fn log_out`, `fn log_out_others`, `fn start_over`, `fn keep_data`, `fn delete_account`, `fn undo_join`
- What is known while logging in (session, sync key, account) lives only in memory. `begin` is the first to write the keychain item (service `T-Shirt sync key`, account the library's folder) and the state.
- `App::change_settings` is split, so that `App::settings_changed(&self)` does what follows a change (menu, windows, player). Applying what was fetched calls that without marking anything.

- [ ] **Step 1: Add automation commands** `sync email X`, `sync code X`, `sync create X`, `sync unlock X`, `sync begin settings,themes`, `sync choose …`, `sync now`, `sync status`, `sync cancel`, and `setting search_engine X`. Automation builds keep the sync key in the `T_SHIRT_DATA` folder instead of the keychain, and `T_SHIRT_TEST_KEYCHAIN=refuse` makes reading it fail.
- [ ] **Step 2: Write the failing script** `server/test/two_macs.ts`, which starts the pretend server and two apps with folders of their own, and checks:
  - a theme saved on one is on the other after `sync now`, and a plain change arrives by itself within 5 seconds of the next sync;
  - after both ask at once to create the account, one is told it exists, unlocks with the first one's password, and both sync (Review Focus 2);
  - offline changes on both arrive after `online`;
  - after `expire` the status is `LogInAgain`, and changes made meanwhile are sent after logging in;
  - with the keychain refusing, the status is `Locked` and it was read once, not once per sync (Review Focus 4);
  - after `rewind` the status is `OlderServer`, and nothing is sent;
  - neither app's log, with full logging, nor `dump` contains the password, code, recovery code, keys, tokens, or the name of the theme.
- [ ] **Step 3: Run it.** `deno run -A server/test/two_macs.ts`. Expected: FAIL.
- [ ] **Step 4: Implement.** One worker thread, one sync at a time; a request for another while it runs makes one more run afterwards. Sync at start, 2 seconds after the last change, on `NSWorkspaceDidWakeNotification`, when the network returns, and every 5 minutes. After failures wait 1, 2, 4 … up to 30 minutes. Renew the session when less than a minute is left, and save the new refresh token before using the new access token.
- [ ] **Step 5: Run it**, and `cargo test --workspace`. Expected: PASS.
- [ ] **Step 6: Commit** `Sync settings and themes in the background`.

### Task 8: Turning sync on

**Files:**
- Create: `mac/src/sync_settings.rs`
- Modify: `mac/src/settings.rs` (tab, `closed`, shared helpers `pub(crate)`), `mac/src/automation.rs`

**Interfaces:**
- Consumes: Task 7.
- Produces: `fn page(app: &App) -> Page`, `fn closed()`, `settings::show_sync(app: &App)`.
- Steps: `Email`, `Code`, `Create`, `Recovery`, `Unlock`, `Choose`. The text is that of the spec, word for word.

- [ ] **Step 1: Make `TABS` a list built when the settings open**, with `Sync` after `Appearance` when `sync::is_available()`. Replace the fixed positions `APPEARANCE`, `EXTENSIONS` and `SHORTCUTS` by the tabs' names, so that the other tabs keep working with and without it.
- [ ] **Step 2: Build the steps.** Return moves on, Escape or **Back** goes back. While something is running, the button is off and says "Checking…". Problems show in one line under the field. The code step has **Send Again**, available after 60 seconds. Password fields are secure ones and are emptied when the step is left. `Choose` has the four switches with their descriptions, all on; **Start Syncing** is off when all four are off.
- [ ] **Step 3: Closing the settings before Start Syncing calls `sync::cancel`**, which also ends the session on the server.
- [ ] **Step 4: Check in the app**, with the pretend server and automation. Screenshots of each step in the Default, Blake and Michael (light) themes: nothing cut off, seven tabs fit at the smallest window size. A wrong code, a weak password, two passwords that differ and a wrong sync password each show their line. Close the settings at each step, and quit at `Choose`: `sync status` is `Off` after starting again, and `dump` has no records. (Review Focus 3)
- [ ] **Step 5: Run** `cargo test --workspace`. Expected: PASS.
- [ ] **Step 6: Commit** `Add logging in to sync, and choosing what to sync`.

### Task 9: Once sync is on

**Files:**
- Modify: `mac/src/sync_settings.rs`, `mac/src/menu.rs`, `core/src/shortcuts.rs`, `mac/src/welcome.rs`

**Interfaces:**
- Consumes: `settings::show_sync`, Task 7.
- Produces: `Command::Sync`, titled "Sync…", without a default shortcut.

- [ ] **Step 1: Show the state**: email, status in the spec's words, **Sync Now**, and the four switches, which call `sync::choose` at once. All off shows "Sync is paused. Nothing is switched on."
- [ ] **Step 2: Add the actions**, with Touch ID first where the spec asks for it: change password, new recovery code, log out, log out other Macs, delete account. Deleting and logging out others ask once more, saying what will happen. After joining, **Undo** shows until the settings close. A pending start-over shows its date and **Keep My Data**.
- [ ] **Step 3: Add the menu item** below **Settings…**, and the line on the first step of the walkthrough. Both are left out when sync is not available, and the line also once somebody is logged in.
- [ ] **Step 4: Extend `two_macs.ts`**, and expect PASS:
  - switching off site lists on one Mac keeps the other's sites, and switching it on again combines them;
  - after a new password, the old one no longer unlocks a third Mac, and Macs already on keep syncing;
  - after logging out other Macs, the second is asked to log in, then for the new password, and its waiting change is sent;
  - a recovery code unlocks a Mac, and an old code does not once there is a new one;
  - deleting the account leaves both Macs' settings and themes in place;
  - starting over is refused before 7 days, and an unlocked Mac can stop it.
- [ ] **Step 5: Check in the app**: screenshots of the tab in each status, the menu and the walkthrough, with sync available and not.
- [ ] **Step 6: Commit** `Add managing sync, its menu item and its line in the walkthrough`.

### Task 10: The real server

Needs the owner: a Supabase account with two projects, one for tests and one for real use.

**Files:**
- Create: `server/README.md`, `server/backup.sh`
- Modify: `mac/src/sync/network.rs` (address and publishable key), `README.md`

- [ ] **Step 1: Write `server/README.md`**: the settings to choose in the dashboard (codes of 6 digits that last 10 minutes, `{{ .Token }}` in both email templates, no other way to log in, rows per request at least 500), how to apply the migration and deploy the function, and how to restore a backup. The owner enters secrets in the dashboard or their own terminal.
- [ ] **Step 2: Set up the test project** and run the checks of Task 6 and `two_macs.ts` against it, with codes the owner reads from their inbox. The free plan sends 2 codes an hour. Also run two `put_records` at the same moment, 50 times: no record lost, no revision used twice.
- [ ] **Step 3: Run Supabase's own security check** in the dashboard. Expected: no errors about access rules.
- [ ] **Step 4: Measure unlocking** on the owner's slower Mac. Expected: about a second or less. Otherwise bring the numbers to the owner before changing the settings of Argon2id.
- [ ] **Step 5: Write `backup.sh`** for the server PC: `pg_dump` over a connection that only reads, encrypted with `age` to a key whose private half is not on that PC, 14 days kept, and an exit code other than 0 when the project does not answer or the database is past 350 MB. Restore one into the test project and compare the number of rows.
- [ ] **Step 6: Set up the real project, put its address and publishable key in `network.rs`, and add to the README's Privacy section:** "Sync is an optional preview. When it is on, T-Shirt also contacts its sync server, which keeps your email address and an encrypted copy of what you chose to sync."
- [ ] **Step 7: Run everything once more**: `cargo test --workspace`, `deno test -A server/test/`, `two_macs.ts`. Expected: PASS.
- [ ] **Step 8: Commit** `Connect sync to its server`. The owner decides about pushing, the version and trying it on both Macs.

# Accounts and encrypted sync in T-Shirt

Status: approved, 2026-12-27. Nothing is built yet.

## Intent

Somebody who uses T-Shirt on more than one Mac logs in on each and finds the same settings and themes there, and in later stages the same Tees, notes, bookmarks and passwords. It must be simple to use, and safe enough that strangers can trust it with their data.

Success: on a second Mac, logging in and typing one password brings over the settings and themes. After that, a change on one Mac shows up on the other without anyone thinking about it. Whoever runs or steals the server cannot read any of it without guessing somebody's sync password.

## Goals

- Log in with an email address, a code sent to it, and one password.
- That password, the sync password, unlocks the data. It never leaves the Mac.
- Everything is encrypted on the Mac before it is sent.
- T-Shirt works the same offline, logged out, and when the server is down.
- Starts on Supabase's Free plan and moves to Pro without a change to the app.

## Non-goals

- Syncing cookies, website sessions, open windows, downloads, history or website zoom.
- Sharing between people, a web version, or apps for other systems.
- Logging in with Google or another company's account. It could not unlock the data, so a sync password would be needed anyway, and it adds a second login to build, test and secure. It can be added later without changing how data is encrypted.
- Live updates within a second. Changes arrive within minutes.

## Anti-goals

- Nobody has to have an account. Sync is off until somebody turns it on, and T-Shirt does not nag about it.
- Sync must never lose what is on a Mac. When in doubt it keeps both versions or stops and says so.
- A key, password, code or token never appears in a log, a crash report or a command line.

## Approaches

1. **Supabase, with a sync password (chosen).** The database and logging in with email codes come with it. The cost is a monthly fee once strangers use it, and access rules that have to be right.
2. **A server of our own on the user's PC.** No fee, but sync for strangers would depend on one home's power, internet and backups.
3. **Vercel.** Good for websites. The database and login would both come from other services, which leaves more parts to connect and secure.
4. **An encrypted file in iCloud Drive.** No server or login, but it needs the same Apple ID on every Mac.
5. **Approving each new Mac from an old one, instead of a password.** Leaves nothing to guess, and so is safer against a stolen database. Dropped because it adds steps and needs the old Mac at hand.

## Stages

| Stage | What syncs | Who | Before it opens |
|---|---|---|---|
| 1 | Settings and themes | The owner's Macs, on Free | This design approved |
| 2 | The same | Everyone, since 1.4.0 | The list under "Before strangers use it", which is not finished |
| 3 | Tees, notes, bookmarks | Everyone, since 1.4.0 | Tried on the owner's Macs |
| 4 | Passwords | Everyone, since 1.4.0 | An outside security review is still to come |

This document covers all of them. Stages 3 and 4 were built before stage 2 and opened with it. They are described under "Tees, notes and bookmarks" and "Passwords".

## What people see

### Where to find it

- **Settings, Sync:** a seventh tab, after Appearance. Everything about sync is here.
- **T-Shirt menu, Sync…:** below **Settings…**, opens that tab.
- **The walkthrough of the first start:** one line on its first step, "Already use T-Shirt on another Mac? **Log In**".

Nothing else mentions it. All three were hidden until version 1.4.0, which shows them to everyone.

### Turning it on

```
Sync
Keep settings and themes the same on all your Macs.
Encrypted on this Mac before they are sent. We can't read them.

Email  [                         ]   [ Continue ]
```

1. Type the email address, then the code that was sent to it.
2. If the account is new, T-Shirt asks for a sync password:

```
Create a sync password
It unlocks your data on your other Macs. We never see it,
so we can't reset it.

Password  [                         ]   [ Suggest One ]
Again     [                         ]

[ Turn On Sync ]
```

3. T-Shirt then offers a recovery code, with **Copy**, **Save…** and **Skip**. Skipping says plainly: "Without it, a forgotten sync password can only be changed on a Mac that is already synced."

4. T-Shirt asks what to sync. Nothing is sent or changed before this is answered:

```
What do you want to sync on this Mac?

[x] Settings     Search engine, ad blocker, window options
[x] Themes       Chosen theme, your saved themes, transparency
[x] Shortcuts    Keyboard shortcuts you changed
[x] Site lists   Sites with their own link or ad blocker rules

You can change this in Settings at any time.

                                   [ Cancel ]  [ Start Syncing ]
```

These four start switched on. **Passwords**, **Tees** and **Bookmarks** are below them and start switched off, also for whoever synced before they were there. Switching on passwords asks for Touch ID, as whoever knows the sync password can then read those of this Mac. At least one switch has to be on to start.

### Another Mac

Log in the same way, then type the sync password, then choose what to sync on this Mac. **Forgot It?** offers the recovery code, changing the password on a synced Mac, or starting over.

The first time a Mac joins, settings from the account replace those of the Mac, while its saved themes and lists of sites are added to the account's. The settings it had are kept as a copy, and **Undo** brings them back and logs this Mac out, so that the other Macs keep what they have. It is offered until the settings are closed.

### Once it is on

```
Sync                                         ana@example.com
Synced 2 minutes ago                          [ Sync Now ]

Sync on this Mac
[x] Settings   [x] Themes   [x] Shortcuts   [ ] Site lists

Change Sync Password…     New Recovery Code…
Log Out                   Log Out Other Macs…
Delete Account…
```

Problems show here, as one line and a button, and never as a dialog over a page. Changing the password, making a recovery code, logging out other Macs and deleting the account ask for Touch ID first, through `mac/src/auth.rs`.

The switches are the same as when sync was turned on, and count for this Mac only: a work Mac can sync just the themes. Switching one off stops sending and receiving that kind of data here. What is on the Mac, in the account and on other Macs stays. Switching it on again works as when a Mac joins: the account's values win, and themes and sites are combined. With all of them off, sync is paused and the tab says so.

**Log Out** keeps everything on the Mac and forgets the key and the session.

## What syncs in stage 1

| Switch | Data | How it is split |
|---|---|---|
| Settings | Search engine, title bar, copy on select, bookmarks row, new window page, visualizer, ad blocker on or off | One record per setting |
| Themes | Saved themes | One per theme |
| Themes | Unnamed custom theme, transparency, see-through pages | One record each |
| Themes | Chosen theme | One record, which names a built-in theme or gives the ID of a saved one |
| Shortcuts | Changed shortcuts | One per command |
| Site lists | Excluded sites, sites without the ad blocker | One per site |

Not synced: `awake_pages`, which depends on the memory of the Mac, and `welcomed`. `save_passwords` and `never_save_passwords` sync with the passwords.

Splitting this finely means that two Macs only conflict when they change the same thing.

`SavedTheme` gets an `id`, because names can change and two Macs can use the same one. It starts with the time the theme was made, so sorting by it keeps themes in order, and ends in random digits. If two synced themes have the same name, the one with the higher ID is shown under another name from the existing `free_name`, so that every Mac settles on the same names. When a Mac joins, a theme with the same name and colors as one in the account is not added twice.

## Security

### Keys

```
sync password --Argon2id--> password key --+
                                           +--> each unwraps the sync key
recovery code --HKDF------> recovery key --+

sync key --HKDF--> record key   encrypts records
               +-> name key     hides what a record is
               +-> write key    proves to the server that a Mac was unlocked
```

- **Sync key:** 32 random bytes from the system, made on the first Mac. It is kept in the keychain, in an item under the library's folder as the vault's key is.
- **Password key:** Argon2id with 64 MiB, 3 passes, 4 lanes and a random salt of 16 bytes. This is above the [OWASP minimum](https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html). The numbers are stored with the wrapped key so that they can go up later. The app refuses any below its own minimum or above a sane maximum. The password is put in Unicode form NFKC first, so that it is the same from every keyboard. The work happens off the main thread.
- **Recovery code:** 128 random bits, shown in groups, in an alphabet without letters that look alike. It is random, so HKDF is enough.
- **HKDF** is HKDF-SHA256 with a different label for each use.
- **Encryption:** AES-256-GCM with a random nonce for every write, as in `core/src/vault.rs`. The user's ID, record name, key generation and format version are authenticated with it, so the server cannot pass off one record as another or as another person's.
- **Record names** are an HMAC-SHA256 of the kind and the ID, such as `setting/search_engine`, so the server cannot see which settings somebody has changed.
- **Size:** records are padded to the next multiple of 256 bytes before encryption.

New crates: `argon2`, `hkdf`, `hmac`, `sha2`, `unicode-normalization`, `zeroize` and `zxcvbn`. Keys and the password are wiped from memory after use.

### The sync password

At least 12 characters, and a `zxcvbn` score of 4 out of 4. **Suggest One** makes five random words from a list in the app. This matters more than anything else here: an attacker with a copy of the database can guess as often as they like, and only a good password and Argon2id stand in the way.

### Logging in

Supabase Auth, called directly over HTTPS:

- One-time codes of 6 digits, sent by email, that last 10 minutes. The server never gets a password, not even a scrambled one: the sync password is only used on the Mac, after the code was accepted.
- The database clears any password that is set for a login, and refuses to move a login to another address (`0003_only_codes.sql`). Otherwise somebody who got into an inbox once could keep the login.
- The refresh token is encrypted in the library with a key derived from the sync key. The keychain then holds one item for sync, and macOS asks about at most one more item after an update.

The publishable Supabase key is part of the app and is not a secret. The service key is only ever in Supabase, never in the app, the repository or its workflows.

### Who can do what

| Attacker has | Can | Cannot |
|---|---|---|
| Copy of the database | See emails, times, sizes and number of records; guess sync passwords | Read data without a correct guess |
| Control of the server | The same, and block, delete or hold back data, also by giving a Mac that joins an old copy | Change a record, or have a Mac go back to an older one than it has |
| Somebody's email account | Download the encrypted data and guess; ask to start over, which takes 7 days | Read it, or change it, without the sync password |
| The sync password alone | Nothing | Log in |
| An unlocked Mac with malware | Read what that Mac can read | Be stopped by this design |

A Mac remembers the highest revision it has seen and stops with a warning if the server goes back to an older one. A Mac that has never synced cannot notice this, and neither can any Mac tell that the server is holding back a single record. If the server sends an older edit of something than the Mac has, the Mac keeps its own and sends it again. This relies on the times of edits. A server that lies about the time can only upset the order of edits that it has not received yet.

### Write key

A login alone may read the encrypted records but not write. The server keeps the SHA-256 of the write key and every write has to bring the key itself. So somebody with access to an inbox cannot wreck the data at once.

### Changing keys

- **Change Sync Password** wraps the same sync key again. The old password no longer works for new logins, but could still open an old copy of the database.
- **Log Out Other Macs** is for a lost Mac or a password somebody else knows. It asks for a new sync password, makes a new sync key, encrypts every record again, replaces all of them in one step, makes a new recovery code and ends the other sessions. The other Macs keep their data and ask to log in. What a lost Mac already copied cannot be taken back.
- **Start Over** deletes the synced copy when both the password and the recovery code are gone. Without the write key it takes 7 days, and unlocked Macs show a warning with **Keep My Data** meanwhile. From stage 2 an email says so too.
- **Delete Account** deletes the records and the login at once, and needs the write key.

## Server

Three tables, kept as SQL in `server/supabase/migrations`:

```
accounts  user_id, key_generation, revision, write_key_hash,
          password_salt, password_settings, key_by_password,
          key_by_recovery (or null), start_over_at (or null)
records   user_id, name, revision, key_generation, sealed
          primary key (user_id, name)
limits    user_id, window_start, requests
```

- Row-level security is on for every table. People may read only their own `accounts` and `records` rows, never `write_key_hash`, and may write to no table directly.
- Writing goes through database functions, which take the user only from the login token, check the write key, and have a fixed `search_path`: `create_account`, `put_records`, `change_keys`, `check_write_key`, `replace_everything`, `request_start_over`, `cancel_start_over`, `finish_start_over`.
- `put_records` takes the revision each change was based on. If the record has changed since, it is refused and the current one is returned. The account's row is locked meanwhile, so revisions become visible in order and a Mac that asks for "everything after 41" misses nothing.
- Deleting a login needs the service key, so an Edge Function, `delete-account`, does it.
- Limits: 64 KB per record, 10,000 records and 10 MB per account, 100 records per call, and 60 writes a minute.

## In the app

| Part | Does |
|---|---|
| `core/src/sync/keys.rs` | Derives, wraps and unwraps keys |
| `core/src/sync/records.rs` | Turns settings and themes into records and back |
| `core/src/sync/merge.rs` | Decides what to send, apply or keep |
| `core/src/store.rs` | A `sync_records` table and schema version 2 |
| `mac/src/sync.rs` | When to sync, the keychain, the state shown |
| `mac/src/sync/network.rs` | Requests to Supabase |
| `mac/src/settings/sync.rs` | The Sync tab |

`core` does no networking: it takes the server as a trait, so tests can use one in memory. Requests use `NSURLSession` and not `curl`, which the updater uses, because the arguments of a command can be seen by other programs on the Mac.

Raising the schema version means an older T-Shirt will not open the library afterwards. `Store::prepare` already makes a backup before such a change.

### Finding changes

`Library::set_settings` is the one place where settings change. It compares old and new and marks the records that differ as changed, in the same transaction as the settings. A change made offline, or just before quitting, is therefore still sent later. Applying what came from the server goes through a path that marks nothing.

### When it syncs

When T-Shirt starts, 2 seconds after the last change, when the Mac wakes, when the network returns, and every 5 minutes while in use. Failures wait longer each time, up to 30 minutes. Checking without changes only fetches the account's revision.

### Conflicts

Fetch first, then send. If a record changed on both sides, the later edit wins; on a tie, the higher device ID does, so all Macs agree. The time of an edit is always later than the version it replaces, so a slow clock cannot undo newer work. Times more than a day ahead of the server's are treated as the server's time.

A deletion is a small encrypted record that says so. The server cannot tell it from any other.

Records that this version does not know, for example from a newer T-Shirt, are left alone.

After an update that knows more kinds (`KINDS` in `merge.rs`), everything is fetched once more, so that nothing that was skipped stays missing.

After Start Over, the account counts its revisions from the beginning. A Mac from before then notices because the server refuses its write key. It asks for the new sync password and joins as if for the first time.

## When something goes wrong

| What | Shown | Then |
|---|---|---|
| Offline or server down | "Waiting for the internet" or "Can't reach sync" | Tries again |
| Session ended | "Log in again" | Data stays, changes wait |
| Password changed with new keys elsewhere | "Enter your new sync password" | Changes wait, then are sent |
| A record fails to decrypt | "Some synced data is damaged" | Skipped and never overwritten; the rest syncs |
| Server went back in time | "The server has an older copy" | Stops; offers to send this Mac's data |
| Account full | "Sync is full" | Fetches but does not send |
| Project paused or over its limit | "Can't reach sync" | The owner is told by the check below |

## Running it

- **Free, stage 1:** one project for testing and one for real use, which is the limit of 2. Supabase's own email sends codes only to addresses on the project's team, 2 an hour. That is enough for the owner's Macs, since a Mac stays logged in. Automated tests use a pretend server, which sends no email. If the limit gets in the way, an email service can be connected on Free too.
- **Backups:** a scheduled job on the owner's server PC exports the database every day, encrypts the file, because it has email addresses in it, and keeps 14 days. Restoring one is tried once before stage 2.
- **Check:** the same job reports when the project does not answer, or is past 70% of its space.
- **Pausing:** Free projects pause after a week without use. The daily export may be enough to prevent this; that has to be tried.

### Before strangers use it

- Pro plan, spend cap on, and a second person's review of the access rules
- An email service and a domain, which nobody but the team can log in without, and a limit on sign-ups against abuse
- Privacy policy, terms, data export, and advice on privacy law such as GDPR
- A plan for a breach: who is told, how, and how all sessions are ended
- The README's Privacy section, which now says T-Shirt has no account and contacts only GitHub and EasyList, gets a sentence about the optional preview in stage 1, and is rewritten for stage 2

## Testing

- **Keys:** published test vectors for Argon2id and HKDF; a wrong password, changed byte, swapped record, other user's record and weak Argon2 settings are all refused.
- **Merging:** `quickcheck` makes random edits on three pretend Macs that are online and offline in any order, and checks that all end up the same and no saved theme is lost.
- **Server:** SQL tests against real PostgreSQL inside Deno (PGlite), as this needs no Docker: one user cannot see or change another's rows, nobody can write to a table directly, a wrong write key is refused, limits hold, and a write based on an old revision is refused. Two writes at the same moment are tried against the real test project, as PGlite has one connection.
- **App:** two copies with different `T_SHIRT_DATA` folders and a pretend server, driven through automation. Then the real test project: logging in, a second Mac, a forgotten password, and logging out other Macs.
- **Secrets:** a test run with full logging is searched for the password, code, keys and tokens.

## Tees, notes and bookmarks

`core/src/sync/tees.rs` turns the sidebar into items and back.

- **Names.** `NodeId` counts up on each Mac by itself, so every synced row also has a random name that is the same everywhere.
- **Items.** Where a row is (its kind, parent and order), its address and title, what the person chose for it, and the text of a note are separate records, so that moving a Tee on one Mac and renaming it on another both count. A bookmark is one record, as there can be thousands.
- **Order** is a text that sorts between those of its neighbors, so that moving one row changes one record.
- **Finding changes.** The sidebar is compared with what was synced last, 4 seconds after the last change and before each sync, also without a connection. A title that changes alone is not sent, as some pages change theirs all the time.
- **What does not fit together** is settled the same way on every Mac: a row whose folder was deleted goes to the top level, and if two folders were put into each other, the one moved last does.
- **What has not arrived yet**, such as a page whose folder is missing, is neither shown nor deleted.
- **Nothing written is lost.** If a note changed on two Macs, or on one while the other deleted it, the text that would be lost gets a note of its own, named "(other version)". What another Mac deleted can be brought back with Undo Delete.
- **Joining** adds the rows of the Mac below those of the account. Rows that are the same at the same place are not doubled. Undo after joining leaves them.
- Not synced: new Tees that were not used yet, notes and addresses over 40,000 bytes, the name of the folder of bookmarks, history, downloads and windows.
- A page that is loaded in the background goes to sleep when another Mac takes it elsewhere, and the one that is showing stays as it is.

## Passwords

Each login is one record, named by its site and username, so the same login on two Macs is the same record. Its value is the password. The settings for saving passwords sync along.

- **Nothing about a login is stored unencrypted.** The library file is not encrypted, so what the sync remembers about logins is kept inside the vault, sealed with the key in the keychain, and not in `sync_items`. The list of sites and usernames that used to be beside the vault moves into it.
- **All or nothing.** The vault, the sync state and the other items are saved in one transaction.
- **A wrong change locks nobody out.** What a sync replaces or deletes is kept in the vault for 30 days. The password manager shows it, with **Use Again** or **Restore**. When a Mac joins, the account's password wins, and the Mac's own is kept the same way.
- **Without the vault's key, the sync stops.** If macOS does not give it out, nothing is fetched or sent, and the tab says so. macOS is not asked again until the person wants something with their passwords.
- **Wiped from memory.** The sync password, keys and session tokens are wiped after use. The copies that macOS makes for text fields cannot be.

This does not protect against a program that runs as the same person on an unlocked Mac, nor against a sync password that can be guessed. An outside review has not happened yet.

## Calls made while writing this

These were not discussed and are open to change:

- A sync password of at least 12 characters, with a strength check
- The recovery code is offered, not required
- Settings from the account win when a Mac joins; themes and sites are combined
- **Log Out Other Macs** covers all of them at once; there is no list of Macs
- 7 days to start over without the password
- Sync has a tab of its own, a menu item and a line in the walkthrough
- What to sync is chosen for each Mac, not for the account
- `awake_pages` stays on each Mac

## To confirm during the work

- Whether the daily export keeps a Free project from being paused
- That unlocking takes less than about a second on the slowest supported Mac

## Needed from the owner

- A Supabase account with two projects
- An email service and a domain, before stage 2
- The secrets are entered in the Supabase dashboard by the owner, and never pasted into a chat or the repository

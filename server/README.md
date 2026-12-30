# The sync server

A [Supabase](https://supabase.com) project keeps an email address and encrypted records for
everybody who syncs. The design is in `docs/specs/2026-12-27-account-sync-design.md`.

Never put a secret key, the database password or an email password into this repository, a chat, or
the arguments of a command. The app needs only the project's URL and **publishable key**, which are
not secret.

## Setting up a project

Use one project for tests and another for real use.

1. **Tables and rules.** In the dashboard, open **SQL Editor**, paste
   the files in `supabase/migrations`, and run each once, in order.
2. **Deleting accounts.** Deploy the function `delete-account` from
   `supabase/functions/delete-account/index.ts`, with **Verify JWT** switched off: it checks the
   login itself.
3. **Login.** Under **Authentication, Sign In / Providers**, leave only **Email** on, and set
   **Email OTP expiration** to 600 seconds.
4. **Email.** T-Shirt asks for a 6-digit code, so both templates, **Magic link or OTP** and
   **Confirm sign up**, have to say `{{ .Token }}`, and must not have a link. Free projects made
   since June 2026 can change templates only with their own email service, under
   **Authentication, Emails, SMTP Settings**. The built-in one also sends just 2 emails an hour, and
   only to the project's team.
5. **Rows.** Under the settings of the Data API, **Max rows** has to be at least 500.
6. **Check.** Run the **Security Advisor**. It must not report errors.

### Letting GitHub deploy

Supabase's GitHub integration can do steps 1 and 2 after each push. Its working directory is
`server`. With **Deploy to production** on, everything pushed to the production branch changes the
real database at once, so leave it off until that is wanted. Do not use it for a project whose
tables were already made by hand.

Linking a project may not deploy anything by itself: the next push to the production branch does.
The settings of steps 3 to 5 are never deployed, so set them in the dashboard.

## Tests

    deno test -A --config server/deno.json server/test/
    cargo build -p t-shirt --features automation
    deno run -A --config server/deno.json server/test/two_macs.ts target/debug/t-shirt
    deno run -A --config server/deno.json server/test/sync_tab.ts target/debug/t-shirt

They use a pretend server on this Mac, with the real tables and rules.

## Backups

Free projects have none, so `backup.sh` makes one a day on another computer.

1. Run `age-keygen` on a **different** computer, and keep the private key there.
2. Run `backup_role.sql` once in the SQL Editor. It makes the role `sync_backup`, which can read
   the four tables that the script exports and change nothing. The file says how to give it a
   password.
3. Put the **Session pooler** connection of the project into `~/.pg_service.conf` as
   `[t-shirt-sync]`, and the role's password into `~/.pgpass`. Only you may read that file.
4. Run `backup.sh FOLDER AGE_PUBLIC_KEY` every day, and have the scheduler tell you when it fails.
5. Restore one into an empty project before you rely on them.

To restore into an empty project that has the tables:

    age --decrypt --identity KEY_FILE sync-DATE.sql.age | psql

-- The database role for backup.sh. Run this once in the SQL Editor, after the migration.
--
-- It cannot log in before it has a password. Give it one of its own afterwards, on a computer with
-- psql, with the command \password sync_backup, which does not leave the password in any log.
--
-- Without bypassrls, pg_dump refuses to export tables that have rules about who sees which rows.

create role sync_backup login bypassrls;
grant usage on schema public, auth to sync_backup;
grant select on public.accounts, public.records, auth.users, auth.identities to sync_backup;

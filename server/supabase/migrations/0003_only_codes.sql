-- This Source Code Form is subject to the terms of the Mozilla Public
-- License, v. 2.0. If a copy of the MPL was not distributed with this
-- file, You can obtain one at https://mozilla.org/MPL/2.0/.

-- People only log in with codes that are sent to their address. Supabase would also let whoever is
-- logged in set a password or move the login to another address, and so keep it for themselves
-- after somebody else's inbox was open to them only once.

create function private.guard_login() returns trigger
language plpgsql set search_path = '' as $$
begin
    -- Supabase itself gives everyone who is new a random one, so this is no error.
    new.encrypted_password := null;
    if tg_op = 'UPDATE' and old.email <> '' and lower(new.email) is distinct from lower(old.email)
    then
        raise exception 'email_change';
    end if;
    return new;
end $$;

revoke execute on function private.guard_login from public, anon, authenticated;

create trigger guard_login before insert or update on auth.users
    for each row execute function private.guard_login();

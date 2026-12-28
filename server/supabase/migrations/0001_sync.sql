-- This Source Code Form is subject to the terms of the Mozilla Public
-- License, v. 2.0. If a copy of the MPL was not distributed with this
-- file, You can obtain one at https://mozilla.org/MPL/2.0/.

-- The sync server of T-Shirt. It keeps what Macs encrypted, and cannot read any of it.
--
-- People may read their own rows. They write only through the functions below, which take the
-- person from their login, and which want the write key: a Mac only has it once the sync password
-- unlocked it there. So a login alone, for example with somebody's inbox, changes nothing.
--
-- Errors are raised with one word as their message, which the app understands.

create table public.accounts (
    user_id uuid primary key references auth.users on delete cascade,
    key_generation integer not null default 1,
    -- Goes up by one with each record that is stored.
    revision bigint not null default 0,
    write_key_hash text not null,
    password_salt text not null,
    password_settings jsonb not null,
    key_by_password text not null,
    key_by_recovery text,
    -- When somebody asked to start over, which they can finish a week later. In milliseconds
    -- since 1970.
    start_over_at bigint,
    check (length(password_salt) <= 100),
    check (length(password_settings::text) <= 200),
    check (length(key_by_password) <= 500),
    check (length(key_by_recovery) <= 500)
);

create table public.records (
    user_id uuid not null references public.accounts on delete cascade,
    name text not null,
    revision bigint not null,
    key_generation integer not null,
    sealed text not null,
    primary key (user_id, name)
);
create index records_by_revision on public.records (user_id, revision);

create table public.limits (
    user_id uuid primary key references auth.users on delete cascade,
    window_start timestamptz not null default now(),
    requests integer not null default 0
);

alter table public.accounts enable row level security;
alter table public.records enable row level security;
alter table public.limits enable row level security;

-- Supabase lets everyone use new tables, and leaves the rest to row-level security.
revoke all on public.accounts, public.records, public.limits from public, anon, authenticated;
grant select (
    user_id, key_generation, revision, password_salt, password_settings, key_by_password,
    key_by_recovery, start_over_at
) on public.accounts to authenticated;
grant select on public.records to authenticated;

create policy "People read their own account" on public.accounts
    for select to authenticated using (user_id = (select auth.uid()));
create policy "People read their own records" on public.records
    for select to authenticated using (user_id = (select auth.uid()));

-- Helpers, in a schema that Supabase does not offer to anyone.
create schema private;
revoke all on schema private from public;

create function private.milliseconds() returns bigint
language sql stable set search_path = '' as $$
    select (extract(epoch from now()) * 1000)::bigint
$$;

create function private.hash_of(write_key text) returns text
language plpgsql immutable set search_path = '' as $$
begin
    if write_key is null or write_key !~ '^[0-9a-f]{64}$' then
        raise exception 'wrong_key';
    end if;
    return encode(sha256(decode(write_key, 'hex')), 'hex');
end $$;

-- Count a write of the person, at most 60 a minute.
create function private.count_write(person uuid) returns void
language plpgsql set search_path = '' as $$
declare
    count integer;
begin
    insert into public.limits as l (user_id, requests) values (person, 1)
    on conflict (user_id) do update set
        window_start = case when l.window_start <= now() - interval '1 minute'
            then now() else l.window_start end,
        requests = case when l.window_start <= now() - interval '1 minute'
            then 1 else l.requests + 1 end
    returning requests into count;
    if count > 60 then
        raise exception 'too_many';
    end if;
end $$;

-- The account of whoever is logged in, which nobody else can change until this is done. That
-- also makes revisions visible in order, so that nobody misses one.
create function private.own_account() returns public.accounts
language plpgsql set search_path = '' as $$
declare
    account public.accounts;
begin
    select * into account from public.accounts where user_id = auth.uid() for update;
    if not found then
        raise exception 'no_account';
    end if;
    perform private.count_write(account.user_id);
    return account;
end $$;

-- The same, for somebody who has the write key.
create function private.unlocked_account(write_key text) returns public.accounts
language plpgsql set search_path = '' as $$
declare
    account public.accounts := private.own_account();
begin
    if account.write_key_hash <> private.hash_of(write_key) then
        raise exception 'wrong_key';
    end if;
    return account;
end $$;

-- Refuse accounts with more than 2,000 records or 2 MB.
create function private.check_room(person uuid) returns void
language plpgsql set search_path = '' as $$
declare
    count bigint;
    size bigint;
begin
    select count(*), coalesce(sum(octet_length(sealed)), 0) into count, size
    from public.records where user_id = person;
    if count > 2000 or size > 2 * 1024 * 1024 then
        raise exception 'full';
    end if;
end $$;

create function private.check_record(record jsonb) returns void
language plpgsql set search_path = '' as $$
begin
    if coalesce(octet_length(record ->> 'name'), 0) not between 1 and 128 or
        coalesce(octet_length(record ->> 'sealed'), 0) not between 1 and 65536
    then
        raise exception 'too_large';
    end if;
end $$;

create function public.create_account(
    write_key text, password_salt text, password_settings jsonb, key_by_password text,
    key_by_recovery text
) returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
    person uuid := auth.uid();
begin
    if person is null then
        raise exception 'no_account';
    end if;
    perform private.count_write(person);
    insert into public.accounts (
        user_id, write_key_hash, password_salt, password_settings, key_by_password, key_by_recovery
    ) values (
        person, private.hash_of(create_account.write_key), create_account.password_salt,
        create_account.password_settings, create_account.key_by_password,
        create_account.key_by_recovery
    ) on conflict (user_id) do nothing;
    if not found then
        raise exception 'exists';
    end if;
    return '{}';
end $$;

-- Store records that are still at the revision their change was based on, or new with 0. Returns
-- the others as they are now.
create function public.put_records(write_key text, key_generation integer, records jsonb)
returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
    account public.accounts := private.unlocked_account(put_records.write_key);
    next bigint := account.revision;
    record jsonb;
    current public.records;
    stored jsonb := '[]';
    refused jsonb := '[]';
begin
    if put_records.key_generation is distinct from account.key_generation then
        raise exception 'old_generation';
    end if;
    if jsonb_array_length(put_records.records) > 100 then
        raise exception 'too_large';
    end if;
    for record in select * from jsonb_array_elements(put_records.records) loop
        perform private.check_record(record);
        select * into current from public.records r
        where r.user_id = account.user_id and r.name = record ->> 'name';
        if coalesce(current.revision, 0) is distinct from (record ->> 'based_on')::bigint then
            refused := refused || jsonb_build_object(
                'name', record ->> 'name',
                'revision', coalesce(current.revision, 0),
                'key_generation', current.key_generation,
                'sealed', current.sealed
            );
            continue;
        end if;
        next := next + 1;
        insert into public.records as r (user_id, name, revision, key_generation, sealed)
        values (
            account.user_id, record ->> 'name', next, account.key_generation, record ->> 'sealed'
        )
        on conflict (user_id, name) do update set
            revision = excluded.revision,
            key_generation = excluded.key_generation,
            sealed = excluded.sealed;
        stored := stored || jsonb_build_object('name', record ->> 'name', 'revision', next);
    end loop;
    perform private.check_room(account.user_id);
    update public.accounts a set revision = next where a.user_id = account.user_id;
    return jsonb_build_object('stored', stored, 'refused', refused);
end $$;

-- Wrap the same sync key with another password or recovery code. What is null stays.
create function public.change_keys(
    write_key text, password_salt text, password_settings jsonb, key_by_password text,
    key_by_recovery text
) returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
    account public.accounts := private.unlocked_account(change_keys.write_key);
begin
    update public.accounts a set
        password_salt = coalesce(change_keys.password_salt, a.password_salt),
        password_settings = coalesce(change_keys.password_settings, a.password_settings),
        key_by_password = coalesce(change_keys.key_by_password, a.key_by_password),
        key_by_recovery = coalesce(change_keys.key_by_recovery, a.key_by_recovery)
    where a.user_id = account.user_id;
    return '{}';
end $$;

-- Change to a new sync key, with every record encrypted again, all or nothing.
create function public.replace_everything(
    write_key text, new_write_key text, based_on bigint, password_salt text,
    password_settings jsonb, key_by_password text, key_by_recovery text, records jsonb
) returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
    account public.accounts := private.unlocked_account(replace_everything.write_key);
    next bigint := account.revision;
    record jsonb;
begin
    if replace_everything.based_on is distinct from account.revision then
        raise exception 'changed';
    end if;
    delete from public.records r where r.user_id = account.user_id;
    for record in select * from jsonb_array_elements(replace_everything.records) loop
        perform private.check_record(record);
        next := next + 1;
        insert into public.records (user_id, name, revision, key_generation, sealed)
        values (
            account.user_id, record ->> 'name', next, account.key_generation + 1,
            record ->> 'sealed'
        );
    end loop;
    perform private.check_room(account.user_id);
    update public.accounts a set
        key_generation = account.key_generation + 1,
        revision = next,
        write_key_hash = private.hash_of(replace_everything.new_write_key),
        password_salt = replace_everything.password_salt,
        password_settings = replace_everything.password_settings,
        key_by_password = replace_everything.key_by_password,
        key_by_recovery = replace_everything.key_by_recovery,
        start_over_at = null
    where a.user_id = account.user_id;
    return jsonb_build_object('revision', next, 'key_generation', account.key_generation + 1);
end $$;

create function public.check_write_key(write_key text) returns jsonb
language plpgsql security definer set search_path = '' as $$
begin
    perform private.unlocked_account(check_write_key.write_key);
    return '{}';
end $$;

-- Ask to delete the synced copy without the write key. Asking again keeps the first time.
create function public.request_start_over() returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
    account public.accounts := private.own_account();
begin
    update public.accounts a set start_over_at = coalesce(a.start_over_at, private.milliseconds())
    where a.user_id = account.user_id;
    return '{}';
end $$;

create function public.cancel_start_over(write_key text) returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
    account public.accounts := private.unlocked_account(cancel_start_over.write_key);
begin
    update public.accounts a set start_over_at = null where a.user_id = account.user_id;
    return '{}';
end $$;

create function public.finish_start_over() returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
    account public.accounts := private.own_account();
begin
    if account.start_over_at is null or
        account.start_over_at > private.milliseconds() - 7 * 24 * 60 * 60 * 1000
    then
        raise exception 'too_early';
    end if;
    delete from public.accounts a where a.user_id = account.user_id;
    return '{}';
end $$;

revoke execute on all functions in schema private from public, anon, authenticated;
revoke execute on function
    public.create_account, public.put_records, public.change_keys, public.replace_everything,
    public.check_write_key, public.request_start_over, public.cancel_start_over,
    public.finish_start_over
from public, anon, authenticated;
grant execute on function
    public.create_account, public.put_records, public.change_keys, public.replace_everything,
    public.check_write_key, public.request_start_over, public.cancel_start_over,
    public.finish_start_over
to authenticated;

-- This Source Code Form is subject to the terms of the Mozilla Public
-- License, v. 2.0. If a copy of the MPL was not distributed with this
-- file, You can obtain one at https://mozilla.org/MPL/2.0/.

-- Every saved login and bookmark is a record, and a Tee is two or three. What was deleted stays as a
-- small one. Somebody can have thousands.

-- Refuse accounts with more than 10,000 records or 10 MB.
create or replace function private.check_room(person uuid) returns void
language plpgsql set search_path = '' as $$
declare
    count bigint;
    size bigint;
begin
    select count(*), coalesce(sum(octet_length(sealed)), 0) into count, size
    from public.records where user_id = person;
    if count > 10000 or size > 10 * 1024 * 1024 then
        raise exception 'full';
    end if;
end $$;

revoke execute on function private.check_room from public, anon, authenticated;

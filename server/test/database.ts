/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

// PostgreSQL with the tables of the sync server, and stand-ins for the parts of Supabase that they
// use. The migrations run unchanged.

import { PGlite } from "@electric-sql/pglite";

// Supabase lets these roles use everything new in `public`, which the migration has to undo.
const STAND_INS = `
create role anon;
create role authenticated;
create role service_role bypassrls;
create schema auth;
create table auth.users (
    id uuid primary key default gen_random_uuid(),
    email text unique,
    encrypted_password text,
    last_sign_in_at timestamptz
);
create table auth.identities (
    id uuid primary key default gen_random_uuid(),
    user_id uuid references auth.users on delete cascade
);
create function auth.uid() returns uuid language sql stable as $$
    select (nullif(current_setting('request.jwt.claims', true), '')::jsonb ->> 'sub')::uuid
$$;
grant usage on schema auth, public to anon, authenticated, service_role;
alter default privileges in schema public grant all on tables to anon, authenticated, service_role;
alter default privileges in schema public
    grant execute on functions to anon, authenticated, service_role;
`;

const MIGRATIONS = ["0001_sync", "0002_more_room", "0003_only_codes"];

// deno-lint-ignore no-explicit-any
export type Row = Record<string, any>;

export class Database {
  constructor(readonly raw: PGlite) {}

  /** Run something as the owner of the database. */
  async run(sql: string, parameters: unknown[] = []): Promise<Row[]> {
    return (await this.raw.query<Row>(sql, parameters)).rows;
  }

  async addUser(email: string): Promise<string> {
    return (await this.run("insert into auth.users (email) values ($1) returning id", [email]))[0]
      .id;
  }

  /** Run something as somebody who is logged in, or as nobody. */
  as(user: string | null, sql: string, parameters: unknown[] = []): Promise<Row[]> {
    return this.raw.transaction(async (transaction) => {
      const claims = user === null ? "" : JSON.stringify({ sub: user });
      await transaction.query("select set_config('request.jwt.claims', $1, true)", [claims]);
      await transaction.exec(`set local role ${user === null ? "anon" : "authenticated"}`);
      return (await transaction.query<Row>(sql, parameters)).rows;
    }) as Promise<Row[]>;
  }

  /** Call a function with arguments by name, as Supabase does. */
  async call(user: string | null, name: string, values: Row = {}): Promise<Row> {
    const names = Object.keys(values);
    const list = names.map((key, index) => `${key} => $${index + 1}`).join(", ");
    const parameters = names.map((key) =>
      typeof values[key] === "object" && values[key] !== null
        ? JSON.stringify(values[key])
        : values[key]
    );
    return (await this.as(user, `select public.${name}(${list}) as result`, parameters))[0].result;
  }
}

export async function open(): Promise<Database> {
  const raw = new PGlite();
  await raw.exec(STAND_INS);
  for (const name of MIGRATIONS) {
    const file = new URL(`../supabase/migrations/${name}.sql`, import.meta.url);
    await raw.exec(await Deno.readTextFile(file));
  }
  return new Database(raw);
}

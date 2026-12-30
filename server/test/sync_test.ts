/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

import { assertEquals, assertRejects } from "@std/assert";
import { type Database, open, type Row } from "./database.ts";

const KEY = "ab".repeat(32);
const OTHER_KEY = "cd".repeat(32);
const KEYS = {
  password_salt: "c2FsdA==",
  password_settings: { memory_kib: 65536, passes: 3, lanes: 4 },
  key_by_password: "wrapped",
  key_by_recovery: "recovery",
};

interface World {
  db: Database;
  a: string;
  b: string;
}

/** A test with two users, who both have accounts. */
function test(name: string, body: (world: World) => Promise<void>) {
  Deno.test(name, async () => {
    const db = await open();
    try {
      const a = await db.addUser("a@example.com");
      const b = await db.addUser("b@example.com");
      await db.call(a, "create_account", { write_key: KEY, ...KEYS });
      await db.call(b, "create_account", { write_key: OTHER_KEY, ...KEYS });
      await body({ db, a, b });
    } finally {
      await db.raw.close();
    }
  });
}

function put(db: Database, user: string, records: Row[], more: Row = {}): Promise<Row> {
  return db.call(user, "put_records", { write_key: KEY, key_generation: 1, records, ...more });
}

const record = (name: string, based_on = 0, sealed = "x") => ({ name, based_on, sealed });
const refuses = (action: () => Promise<unknown>, message: string) =>
  assertRejects(action, Error, message);

test("reads_only_own_rows", async ({ db, a, b }) => {
  await put(db, a, [record("one")]);
  await put(db, b, [record("two")], { write_key: OTHER_KEY });
  assertEquals((await db.as(a, "select user_id from accounts")).map((row) => row.user_id), [a]);
  assertEquals((await db.as(a, "select name from records")).map((row) => row.name), ["one"]);
  await refuses(() => db.as(a, "select write_key_hash from accounts"), "permission denied");
  await refuses(() => db.as(a, "select * from limits"), "permission denied");
  for (const table of ["accounts", "records", "limits"]) {
    await refuses(() => db.as(null, `select user_id from ${table}`), "permission denied");
  }
});

test("writes_only_through_functions", async ({ db, a }) => {
  await put(db, a, [record("one")]);
  for (
    const sql of [
      `insert into accounts (user_id) values ('${a}')`,
      "update accounts set revision = 0",
      "delete from accounts",
      `insert into records (user_id, name) values ('${a}', 'x')`,
      "update records set sealed = 'y'",
      "delete from records",
      `insert into limits (user_id) values ('${a}')`,
      "update limits set requests = 0",
      "delete from limits",
    ]
  ) {
    await refuses(() => db.as(a, sql), "permission denied");
  }
  await refuses(() => db.call(null, "request_start_over"), "permission denied");
});

test("second_create_is_refused", async ({ db, a }) => {
  await refuses(
    () =>
      db.call(a, "create_account", { write_key: OTHER_KEY, ...KEYS, key_by_password: "stolen" }),
    "exists",
  );
  assertEquals((await db.as(a, "select key_by_password from accounts"))[0], {
    key_by_password: "wrapped",
  });
});

test("needs_an_account", async ({ db }) => {
  const c = await db.addUser("c@example.com");
  await refuses(() => put(db, c, [record("one")]), "no_account");
  await refuses(() => db.call(c, "request_start_over"), "no_account");
});

test("needs_the_write_key", async ({ db, a }) => {
  const wrong = { write_key: OTHER_KEY };
  await refuses(() => put(db, a, [record("one")], wrong), "wrong_key");
  await refuses(() => db.call(a, "change_keys", { ...wrong, ...KEYS }), "wrong_key");
  await refuses(
    () =>
      db.call(a, "replace_everything", {
        ...wrong,
        ...KEYS,
        new_write_key: OTHER_KEY,
        based_on: 0,
        records: [],
      }),
    "wrong_key",
  );
  await refuses(() => db.call(a, "cancel_start_over", wrong), "wrong_key");
  await refuses(() => db.call(a, "check_write_key", wrong), "wrong_key");
  await refuses(() => db.call(a, "check_write_key", { write_key: "short" }), "wrong_key");
  await refuses(() => db.call(a, "check_write_key", { write_key: null }), "wrong_key");
  await db.call(a, "check_write_key", { write_key: KEY });
});

test("changes_only_the_keys_given", async ({ db, a }) => {
  await db.call(a, "change_keys", {
    write_key: KEY,
    password_salt: null,
    password_settings: null,
    key_by_password: null,
    key_by_recovery: "new recovery",
  });
  const columns = "password_salt, password_settings, key_by_password, key_by_recovery";
  assertEquals((await db.as(a, `select ${columns} from accounts`))[0], {
    ...KEYS,
    key_by_recovery: "new recovery",
  });
});

test("counts_revisions", async ({ db, a }) => {
  assertEquals(await put(db, a, [record("one"), record("two"), record("three")]), {
    stored: [
      { name: "one", revision: 1 },
      { name: "two", revision: 2 },
      { name: "three", revision: 3 },
    ],
    refused: [],
  });
  assertEquals((await db.as(a, "select revision::int from accounts"))[0].revision, 3);
});

test("refuses_an_old_base", async ({ db, a }) => {
  await put(db, a, [record("one", 0, "first")]);
  assertEquals(await put(db, a, [record("one", 0, "second"), record("two")]), {
    stored: [{ name: "two", revision: 2 }],
    refused: [{ name: "one", revision: 1, key_generation: 1, sealed: "first" }],
  });
  const third = await put(db, a, [record("one", 1, "third")]);
  assertEquals(third.stored, [{ name: "one", revision: 3 }]);
});

test("keeps_limits_of_size", async ({ db, a }) => {
  await put(db, a, [record("fits", 0, "x".repeat(65536))]);
  await refuses(() => put(db, a, [record("big", 0, "x".repeat(65537))]), "too_large");
  await refuses(() => put(db, a, [record("n".repeat(129))]), "too_large");
  const many = Array.from({ length: 101 }, (_, index) => record(`r${index}`));
  await refuses(() => put(db, a, many), "too_large");
  await db.run(
    `insert into records (user_id, name, revision, key_generation, sealed)
     select $1, 'n' || n, 1, 1, 'x' from generate_series(1, 9999) n`,
    [a],
  );
  await refuses(() => put(db, a, [record("one more")]), "full");
});

test("keeps_the_limit_of_an_account", async ({ db, a }) => {
  const large = (from: number, count: number) =>
    Array.from({ length: count }, (_, index) => record(`l${from + index}`, 0, "x".repeat(65536)));
  await put(db, a, large(0, 80));
  await put(db, a, large(80, 80));
  await refuses(() => put(db, a, [record("one more")]), "full");
});

test("keeps_the_limit_of_writes", async ({ db, a, b }) => {
  // Creating the account was the first.
  for (let index = 1; index < 60; index++) {
    await put(db, a, []);
  }
  await refuses(() => put(db, a, []), "too_many");
  await put(db, b, [], { write_key: OTHER_KEY });
  await db.run("update limits set window_start = window_start - interval '1 minute'");
  await put(db, a, []);
});

test("replaces_everything", async ({ db, a, b }) => {
  await put(db, a, [record("one"), record("two")]);
  await put(db, b, [record("one")], { write_key: OTHER_KEY });
  const replace = (based_on: number) =>
    db.call(a, "replace_everything", {
      ...KEYS,
      write_key: KEY,
      new_write_key: OTHER_KEY,
      based_on,
      key_by_password: "new",
      key_by_recovery: null,
      records: [{ name: "three", sealed: "y" }],
    });
  await refuses(() => replace(1), "changed");
  assertEquals((await db.as(a, "select name from records")).length, 2);
  await replace(2);
  assertEquals(
    await db.as(a, "select name, revision::int, key_generation, sealed from records"),
    [{ name: "three", revision: 3, key_generation: 2, sealed: "y" }],
  );
  assertEquals(
    (await db.as(
      a,
      "select key_generation, revision::int, key_by_password, key_by_recovery from accounts",
    ))[0],
    { key_generation: 2, revision: 3, key_by_password: "new", key_by_recovery: null },
  );
  assertEquals((await db.as(b, "select name from records")).length, 1);
  await refuses(() => put(db, a, []), "wrong_key");
  await refuses(() => put(db, a, [], { write_key: OTHER_KEY }), "old_generation");
  await put(db, a, [record("four")], { write_key: OTHER_KEY, key_generation: 2 });
});

test("starts_over_after_a_week", async ({ db, a, b }) => {
  await put(db, a, [record("one")]);
  await refuses(() => db.call(a, "finish_start_over"), "too_early");
  await db.call(a, "request_start_over");
  await refuses(() => db.call(a, "finish_start_over"), "too_early");
  await db.call(a, "cancel_start_over", { write_key: KEY });
  assertEquals((await db.as(a, "select start_over_at from accounts"))[0].start_over_at, null);
  await db.call(a, "request_start_over");
  await db.run("update accounts set start_over_at = start_over_at - 604800000");
  // Asking again does not start the week again.
  await db.call(a, "request_start_over");
  await refuses(() => db.call(b, "finish_start_over"), "too_early");
  await db.call(a, "finish_start_over");
  assertEquals(await db.as(a, "select user_id from accounts"), []);
  assertEquals(await db.as(a, "select name from records"), []);
  assertEquals((await db.as(b, "select user_id from accounts")).length, 1);
  await db.call(a, "create_account", { write_key: OTHER_KEY, ...KEYS });
});

test("deleting_the_user_deletes_the_rows", async ({ db, a }) => {
  await put(db, a, [record("one")]);
  await db.run("delete from auth.users where id = $1", [a]);
  for (const table of ["accounts", "records", "limits"]) {
    assertEquals(await db.run(`select * from ${table} where user_id = $1`, [a]), []);
  }
});

test("the_backup_role_reads_everything_and_changes_nothing", async ({ db, a, b }) => {
  await put(db, a, [record("one")]);
  await put(db, b, [record("two")], { write_key: OTHER_KEY });
  await db.raw.exec(await Deno.readTextFile(new URL("../backup_role.sql", import.meta.url)));
  // What pg_dump does, so that it never leaves out rows without saying so.
  await db.raw.exec("set role sync_backup; set row_security = off");
  for (const table of ["public.accounts", "public.records", "auth.users"]) {
    assertEquals((await db.run(`select * from ${table}`)).length, 2);
  }
  await db.run("select * from auth.identities");
  await refuses(() => db.run("select * from public.limits"), "permission denied");
  await refuses(() => db.run("delete from public.records"), "permission denied");
  await refuses(() => db.run("update auth.users set email = 'x'"), "permission denied");
});

test("logs_in_only_with_codes", async ({ db, a }) => {
  const password = async (id: string) =>
    (await db.run("select encrypted_password from auth.users where id = $1", [id]))[0]
      .encrypted_password;
  // The login server gives everyone who is new a random password.
  const [added] = await db.run(
    "insert into auth.users (email, encrypted_password) values ('c@example.com', 'x') returning id",
  );
  assertEquals(await password(added.id), null);
  await db.run("update auth.users set encrypted_password = 'x' where id = $1", [a]);
  assertEquals(await password(a), null);
});

test("keeps_the_address_of_a_login", async ({ db, a }) => {
  const move = (email: string | null) =>
    db.run("update auth.users set email = $1 where id = $2", [email, a]);
  await refuses(() => move("thief@example.com"), "email_change");
  await refuses(() => move(null), "email_change");
  await move("A@example.com");
  await db.run("update auth.users set last_sign_in_at = now() where id = $1", [a]);
  const [user] = await db.run("select email, last_sign_in_at from auth.users where id = $1", [a]);
  assertEquals(user.email, "A@example.com");
  assertEquals(user.last_sign_in_at !== null, true);
});

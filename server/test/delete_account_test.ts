/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

import { assertEquals } from "@std/assert";
import { PretendServer } from "./pretend_server.ts";

Deno.test("deletes_only_with_the_write_key", async () => {
  const server = await PretendServer.start();
  try {
    const key = "ab".repeat(32);
    const post = async (path: string, body: unknown, token?: string) => {
      const response = await fetch(server.url + path, {
        method: "POST",
        headers: { apikey: "anon", ...(token ? { Authorization: `Bearer ${token}` } : {}) },
        body: JSON.stringify(body),
      });
      return { status: response.status, body: await response.json() };
    };
    const logIn = async (email: string) =>
      (await post("/auth/v1/verify", { type: "email", email, token: "123456" })).body.access_token;
    const [a, b] = [await logIn("a@example.com"), await logIn("b@example.com")];
    for (const token of [a, b]) {
      await post("/rest/v1/rpc/create_account", {
        write_key: key,
        password_salt: "",
        password_settings: {},
        key_by_password: "",
        key_by_recovery: null,
      }, token);
    }
    const path = "/functions/v1/delete-account";
    assertEquals((await post(path, { write_key: key })).status, 401);
    assertEquals((await post(path, { write_key: key }, "nonsense")).status, 401);
    assertEquals((await post(path, {}, a)).body.message, "wrong_key");
    assertEquals((await server.dump()).accounts.length, 2);
    assertEquals((await post(path, { write_key: key }, a)).status, 200);
    assertEquals((await server.dump()).accounts.length, 1);
    assertEquals((await post("/rest/v1/rpc/request_start_over", {}, b)).status, 200);
    assertEquals((await post("/rest/v1/rpc/request_start_over", {}, a)).status, 401);
  } finally {
    await server.stop();
  }
});

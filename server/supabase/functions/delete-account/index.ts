/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

// Deletes the login of whoever asks, and with it everything they synced. Only the service key can
// do that, so it happens here and not in the app. Being logged in is not enough: the write key,
// which only an unlocked Mac has, is needed too.

export async function handle(request: Request, env: (name: string) => string): Promise<Response> {
  const answer = (status: number, message: string) => Response.json({ message }, { status });
  const authorization = request.headers.get("Authorization");
  if (request.method !== "POST" || !authorization) {
    return answer(401, "logged_out");
  }
  const url = env("SUPABASE_URL");
  const asUser = {
    apikey: request.headers.get("apikey") ?? "",
    Authorization: authorization,
    "Content-Type": "application/json",
  };
  const user = await fetch(`${url}/auth/v1/user`, { headers: asUser });
  const { id } = await user.json().catch(() => ({}));
  if (!user.ok || typeof id !== "string" || !/^[0-9a-f-]{36}$/.test(id)) {
    return answer(401, "logged_out");
  }
  const body = await request.json().catch(() => ({}));
  const check = await fetch(`${url}/rest/v1/rpc/check_write_key`, {
    method: "POST",
    headers: asUser,
    body: JSON.stringify({ write_key: String(body.write_key) }),
  });
  if (!check.ok) {
    return new Response(await check.text(), {
      status: check.status,
      headers: { "Content-Type": "application/json" },
    });
  }
  await check.body?.cancel();
  const service = JSON.parse(env("SUPABASE_SECRET_KEYS") || "{}").default;
  if (!service) {
    return answer(500, "not_deleted");
  }
  const deleted = await fetch(`${url}/auth/v1/admin/users/${id}`, {
    method: "DELETE",
    headers: { apikey: service },
  });
  await deleted.body?.cancel();
  return deleted.ok ? Response.json({}) : answer(500, "not_deleted");
}

if (import.meta.main) {
  Deno.serve((request) => handle(request, (name) => Deno.env.get(name) ?? ""));
}

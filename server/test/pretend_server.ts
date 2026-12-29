/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

// Answers like Supabase, as far as T-Shirt asks, for trying the app without a real project. The
// tables and rules are the real ones. The code to log in is always 123456.
//
// Commands on the standard input: offline, online, expire (ends every session), rewind (goes back
// to how things were at `mark`), mark, dump, quit.

import { TextLineStream } from "@std/streams/text-line-stream";
import { type Database, open, type Row } from "./database.ts";
import { handle } from "../supabase/functions/delete-account/index.ts";

const SERVICE = "sb_secret_of_the_pretend_server";
const TABLES: Row = {
  accounts: "user_id, key_generation, revision, password_salt, password_settings, " +
    "key_by_password, key_by_recovery, start_over_at",
  records: "name, revision, key_generation, sealed",
};

export class PretendServer {
  /** Users by access token, and by refresh token. */
  access = new Map<string, string>();
  refresh = new Map<string, string>();
  /** The session that each token belongs to. */
  sessionOf = new Map<string, string>();
  /** All tokens there ever were. */
  issued: string[] = [];
  isOffline = false;
  /** How long it takes to renew a session, in milliseconds. */
  renewalTime = 0;
  /** How long it takes to answer anything about the synced data, in milliseconds. */
  answerTime = 0;
  /** The next request to a path with this in it fails, before or after it did what it should. */
  failing: { path: string; isDone: boolean } | null = null;
  /** Every request, without what it says. */
  requests: string[] = [];
  private marked: Row = {};
  readonly server: Deno.HttpServer<Deno.NetAddr>;

  constructor(readonly db: Database) {
    this.server = Deno.serve(
      { port: 0, hostname: "127.0.0.1", onListen: () => {} },
      (request) => this.answerOrFail(request),
    );
  }

  get url(): string {
    return `http://127.0.0.1:${this.server.addr.port}`;
  }

  static async start(): Promise<PretendServer> {
    return new PretendServer(await open());
  }

  async stop() {
    await this.server.shutdown();
    await this.db.raw.close();
  }

  expire() {
    this.access.clear();
    this.refresh.clear();
  }

  async mark() {
    for (const table of ["accounts", "records"]) {
      this.marked[table] = await this.db.run(`select * from ${table}`);
    }
  }

  async rewind() {
    await this.db.run("delete from accounts");
    for (const table of ["accounts", "records"]) {
      await this.db.run(
        `insert into ${table} select * from json_populate_recordset(null::${table}, $1)`,
        [JSON.stringify(this.marked[table], (_, v) => typeof v === "bigint" ? Number(v) : v)],
      );
    }
  }

  async dump(): Promise<Row> {
    const all: Row = {};
    for (const table of ["accounts", "records"]) {
      const [row] = await this.db.run(
        `select coalesce(json_agg(t), '[]')::text as rows from ${table} t`,
      );
      all[table] = JSON.parse(row.rows);
    }
    return all;
  }

  private session(user: string, email: string, id: string = crypto.randomUUID()): Response {
    const [access, refresh] = [`access-${crypto.randomUUID()}`, `refresh-${crypto.randomUUID()}`];
    this.access.set(access, user);
    this.refresh.set(refresh, user);
    this.issued.push(access, refresh);
    this.sessionOf.set(access, id).set(refresh, id);
    return Response.json({
      access_token: access,
      refresh_token: refresh,
      token_type: "bearer",
      expires_in: 3600,
      user: { id: user, email },
    });
  }

  private async answerOrFail(request: Request): Promise<Response> {
    const failing = this.failing;
    if (!failing || !new URL(request.url).pathname.includes(failing.path)) {
      return this.answer(request);
    }
    this.failing = null;
    if (failing.isDone) {
      await this.answer(request);
    }
    return new Response("<html>Bad gateway</html>", { status: 502 });
  }

  private async answer(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const path = url.pathname;
    this.requests.push(`${request.method} ${path}`);
    if (path.startsWith("/rest/")) {
      await new Promise((done) => setTimeout(done, this.answerTime));
    }
    if (this.isOffline) {
      return new Response("<html>Project paused</html>", { status: 540 });
    }
    const fail = (status: number, message: string) =>
      Response.json({ code: "P0001", message }, { status });
    if (!request.headers.get("apikey")) {
      return fail(401, "No API key found in request");
    }
    const token = request.headers.get("Authorization")?.replace("Bearer ", "") ?? "";

    if (path === "/functions/v1/delete-account") {
      return handle(request, (name) =>
        ({
          SUPABASE_URL: this.url,
          SUPABASE_SECRET_KEYS: JSON.stringify({ default: SERVICE }),
        })[name] ?? "");
    }
    if (path.startsWith("/auth/v1/admin/users/") && request.method === "DELETE") {
      // These keys are not tokens, and are refused as such.
      if (request.headers.get("apikey") !== SERVICE || token) {
        return fail(403, "not_admin");
      }
      const user = path.split("/").pop();
      await this.db.run("delete from auth.users where id = $1", [user]);
      for (const tokens of [this.access, this.refresh]) {
        for (const [token, owner] of tokens) {
          if (owner === user) tokens.delete(token);
        }
      }
      return Response.json({});
    }
    const body: Row = request.method === "POST" ? await request.json().catch(() => ({})) : {};
    if (path === "/auth/v1/otp") {
      // As when the project's own email service refuses it.
      if (body.email === "unsent@example.com") {
        return Response.json({ error_code: "unexpected_failure" }, { status: 500 });
      }
      return Response.json({});
    }
    if (path === "/auth/v1/verify") {
      if (body.token !== "123456") {
        return Response.json({ error_code: "otp_expired" }, { status: 403 });
      }
      const [user] = await this.db.run(
        `insert into auth.users (email) values ($1)
         on conflict (email) do update set email = excluded.email returning id`,
        [body.email],
      );
      return this.session(user.id, body.email);
    }
    if (path === "/auth/v1/token") {
      await new Promise((done) => setTimeout(done, this.renewalTime));
      const user = this.refresh.get(body.refresh_token);
      if (!user) {
        return Response.json({ error_code: "refresh_token_not_found" }, { status: 400 });
      }
      // A refresh token works once.
      this.refresh.delete(body.refresh_token);
      const [row] = await this.db.run("select email from auth.users where id = $1", [user]);
      return this.session(user, row.email, this.sessionOf.get(body.refresh_token));
    }

    const user = this.access.get(token);
    if (!user) {
      return fail(401, "JWT expired");
    }
    if (path === "/auth/v1/user") {
      return Response.json({ id: user });
    }
    if (path === "/auth/v1/logout") {
      const others = url.searchParams.get("scope") === "others";
      const mine = this.sessionOf.get(token);
      for (const tokens of [this.access, this.refresh]) {
        for (const [other, owner] of [...tokens]) {
          if (owner === user && (this.sessionOf.get(other) === mine) !== others) {
            tokens.delete(other);
          }
        }
      }
      return new Response(null, { status: 204 });
    }
    try {
      const table = path.match(/^\/rest\/v1\/(accounts|records)$/)?.[1];
      if (table && request.method === "GET") {
        const after = url.searchParams.get("revision")?.replace("gt.", "") ?? "-1";
        const limit = Number(url.searchParams.get("limit") ?? 1000);
        const [row] = await this.db.as(
          user,
          `select coalesce(json_agg(t), '[]')::text as rows from (
             select ${TABLES[table]} from ${table}
             where revision > $1 order by revision limit $2
           ) t`,
          [Number(after), limit],
        );
        return new Response(row.rows, { headers: { "Content-Type": "application/json" } });
      }
      const name = path.match(/^\/rest\/v1\/rpc\/([a-z_]+)$/)?.[1];
      if (name) {
        return Response.json(await this.db.call(user, name, body));
      }
    } catch (error) {
      return fail(400, (error as Error).message);
    }
    return fail(404, "not_found");
  }
}

if (import.meta.main) {
  const server = await PretendServer.start();
  console.log(server.url);
  const lines = Deno.stdin.readable
    .pipeThrough(new TextDecoderStream())
    .pipeThrough(new TextLineStream());
  for await (const line of lines) {
    if (line === "offline" || line === "online") server.isOffline = line === "offline";
    if (line === "expire") server.expire();
    if (line === "mark") await server.mark();
    if (line === "rewind") await server.rewind();
    if (line === "dump") console.log(JSON.stringify(await server.dump()));
    if (line === "quit") break;
  }
  await server.stop();
}

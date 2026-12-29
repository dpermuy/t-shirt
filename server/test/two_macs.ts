/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

// Runs the app twice, as if on two Macs, with a pretend server between them. Needs the path of a
// build with the `automation` feature:
//
//     deno run -A --config server/deno.json server/test/two_macs.ts path/to/t-shirt

import { assert, assertEquals } from "@std/assert";
import { Mac, sleep } from "./mac.ts";
import { PretendServer } from "./pretend_server.ts";

const APP = Deno.args[0];
const EMAIL = "ana@example.com";
const PASSWORDS = ["orchid velvet canyon 41", "granite walnut meadow 58"];
const THEME = "Midnight Marmalade";

const done = (what: string) => console.log(`ok  ${what}`);
const ALL = "settings,themes,shortcuts,sites";
const WITH_PASSWORDS = `${ALL},passwords`;

interface Setup {
  server: PretendServer;
  a: Mac;
  b: Mac;
  /** What must not be anywhere. */
  secrets: string[];
}

/** Run a part of the test with a server and two Macs of its own, and look for secrets after it. */
async function part(test: (setup: Setup) => Promise<void>) {
  const folder = await Deno.makeTempDir();
  const server = await PretendServer.start();
  const macs = ["A", "B"].map((name) => new Mac(APP, name, server.url, `${folder}/${name}`));
  const [a, b] = macs;
  const secrets = [...PASSWORDS, "123456"];
  try {
    macs.forEach((mac) => mac.start());
    await test({ server, a, b, secrets });
    const dump = JSON.stringify(await server.dump());
    await Promise.all(macs.map((mac) => mac.quit()));
    const tokens = server.issued;
    assert(tokens.length >= 4 && a.log.includes("Sync: "));
    const texts = { "the log of A": a.log, "the log of B": b.log, "the server": dump };
    for (const [where, text] of Object.entries(texts)) {
      [...secrets, ...tokens, THEME].forEach((secret, index) => {
        assert(!text.includes(secret), `secret ${index} is in ${where}`);
      });
    }
    for (const mac of macs) {
      const key = await Deno.readFile(`${mac.folder}/T-Shirt sync key of a test`).catch(() => null);
      const hex = key && [...key].map((byte) => byte.toString(16).padStart(2, "0")).join("");
      assert(!hex || !(mac.log + dump).includes(hex));
    }
  } finally {
    await Promise.all(macs.map((mac) => mac.quit().catch(() => {})));
    await server.stop();
    await Deno.remove(folder, { recursive: true });
  }
}

/** Add a theme on one Mac, and have it on the other. */
async function shareTheme({ server, a, b }: Setup) {
  const theme = {
    id: "0123456789abcdef0123456789abcdef",
    name: THEME,
    colors: { background: "#102030", foreground: "#f0e0d0", accent: "#ff8800" },
  };
  await a.run(`setting saved_themes ${JSON.stringify([theme])}`);
  await a.run("sync now");
  await a.until("sent", async () => (await server.dump()).records.length > 0);
  await a.untilStatus("Synced");
  await b.run("sync now");
  await b.untilSetting("saved_themes", THEME, 5000);
}

/** Have both Macs sync with an account. */
async function join(setup: Setup) {
  const { a, b, secrets } = setup;
  await a.step("code", `${EMAIL} 123456`);
  keepCode(secrets, await a.step("create", PASSWORDS[0]));
  assertEquals(await a.step("begin", ALL), "Ok(())");
  await b.step("code", `${EMAIL} 123456`);
  await b.step("unlock", PASSWORDS[0]);
  assertEquals(await b.step("begin", ALL), "Ok(())");
  await shareTheme(setup);
}

/** Look out for a recovery code from now on. */
function keepCode(secrets: string[], answer: string): string {
  const code = answer.match(/^Ok\("([0-9A-Z -]+)"\)$/)?.[1];
  assert(code, "a recovery code");
  const plain = code.replaceAll(/[ -]/g, "");
  secrets.push(code, plain);
  return plain;
}

async function plainSyncing(setup: Setup) {
  const { server, a, b, secrets } = setup;
  const macs = [a, b];
  for (const mac of macs) {
    assertEquals(await mac.status(), "Off");
  }
  await a.run("setting search_engine DuckDuckGo");
  await sleep(3000);
  assertEquals(server.requests, []);
  done("nothing is sent before logging in");

  assertEquals(await a.step("email", EMAIL), "Ok(())");
  assertEquals(await a.step("code", `${EMAIL} 000000`), "Err(Login(WrongCode))");
  for (const mac of macs) {
    assertEquals(await mac.step("code", `${EMAIL} 123456`), "Ok(New)");
  }
  const codes = await Promise.all(macs.map((mac, index) => mac.step("create", PASSWORDS[index])));
  codes.forEach((code) => keepCode(secrets, code));
  assertEquals((await server.dump()).accounts, []);
  done("nothing is stored before Start Syncing");

  const begun = await Promise.all(macs.map((mac) => mac.step("begin", ALL)));
  assertEquals([...begun].sort(), ["Err(Stop(Server(Exists)))", "Ok(())"]);
  const first = begun.indexOf("Ok(())");
  const second = macs[1 - first];
  assertEquals(await second.step("unlock", PASSWORDS[1 - first]), "Err(Secret(WrongSecret))");
  assertEquals(await second.step("unlock", PASSWORDS[first]), "Ok(())");
  assertEquals(await second.step("begin", ALL), "Ok(())");
  await Promise.all(macs.map((mac) => mac.untilStatus("Synced(Some(")));
  done("two Macs that create the account at once end up in one");
  await shareTheme(setup);
  done("a theme gets to the other Mac");

  await b.run("setting search_engine Ecosia");
  const before = server.requests.length;
  await b.until("sent", () => Promise.resolve(server.requests.length > before));
  await sleep(500);
  await b.untilStatus("Synced");
  await a.run("sync now");
  await a.untilSetting("search_engine", "Ecosia", 5000);
  done("a change is sent by itself");

  await a.run("sync choose settings,themes,shortcuts");
  await a.run('setting excluded_sites ["a.example"]');
  await b.run('setting excluded_sites ["b.example"]');
  await a.run("sync now");
  await a.untilStatus("Synced");
  await sleep(2500);
  await b.untilStatus("Synced");
  await a.run("sync now");
  await sleep(500);
  assertEquals(await a.setting("excluded_sites"), '["a.example"]');
  await a.run(`sync choose ${ALL}`);
  await a.untilSetting("excluded_sites", "b.example");
  await a.untilSetting("excluded_sites", "a.example");
  await a.untilStatus("Synced");
  await b.run("sync now");
  await b.untilSetting("excluded_sites", "a.example");
  await b.untilSetting("excluded_sites", "b.example");
  done("lists of sites stay apart while that is off, and come together after");

  server.isOffline = true;
  await a.run("setting new_window_page https://example.com/17");
  await b.run("setting show_visualizer false");
  await Promise.all(macs.map((mac) => mac.untilStatus("Unreachable")));
  server.isOffline = false;
  for (const mac of [a, b, a]) {
    await mac.run("sync now");
    await mac.untilStatus("Synced");
  }
  await a.untilSetting("show_visualizer", "false");
  await b.untilSetting("new_window_page", "example.com/17");
  done("changes made without the server arrive later");
}

async function sessions(setup: Setup) {
  const { server, a, b } = setup;
  await join(setup);
  server.expire();
  await a.run("setting new_window_page https://example.com/18");
  await a.untilStatus("LogInAgain");
  await a.run("setting new_window_page https://example.com/19");
  assertEquals(await a.step("code", `${EMAIL} 123456`), "Ok(Existing)");
  assertEquals(await a.step("unlock", PASSWORDS[0]), "Ok(())");
  assertEquals(await a.step("begin"), "Ok(())");
  await a.untilStatus("Synced");
  await b.run("sync now");
  await b.untilStatus("LogInAgain");
  await b.step("code", `${EMAIL} 123456`);
  await b.step("unlock", PASSWORDS[0]);
  await b.step("begin");
  await b.untilSetting("new_window_page", "example.com/19");
  done("changes made while logged out are sent after logging in");

  // A session can be renewed only once, so both of these have to share the new one.
  server.renewalTime = 1000;
  await a.quit();
  a.start();
  assertEquals(await a.step("password", PASSWORDS[0]), "Ok(())");
  await a.untilStatus("Synced(Some(");
  done("two requests at once renew the session once");

  // A login that failed is still there while the next sync goes on.
  assertEquals(await a.step("code", `${EMAIL} 000000`), "Err(Login(WrongCode))");
  await a.untilStatus("Synced(Some(");
  server.answerTime = 1500;
  await a.run("sync now");
  await a.run("sync cancel");
  server.answerTime = 0;
  await sleep(2500);
  await a.run("sync now");
  await a.untilStatus("Synced(Some(");
  done("cancelling a login during a sync does not stop it for good");

  await a.quit();
  a.start();
  await a.run("sync now");
  assertEquals(await a.step("code", `${EMAIL} 123456`), "Ok(Existing)");
  await a.run("sync cancel");
  await a.untilStatus("Synced(Some(");
  await a.quit();
  a.start();
  await a.run("sync now");
  await a.until("renewed", () => Promise.resolve(a.count("keychain read T-Shirt sync key") > 0));
  await a.untilStatus("Synced(Some(");
  server.renewalTime = 0;
  done("a login that is cancelled changes nothing");
  await a.quit();
  a.start({ T_SHIRT_TEST_KEYCHAIN: "refuse" });
  await a.untilStatus("Locked");
  for (const pages of [20, 21]) {
    await a.run(`setting new_window_page https://example.com/${pages}`);
    await sleep(2500);
  }
  assertEquals(await a.status(), "Locked");
  assertEquals(a.count("keychain read T-Shirt sync key"), 1);
  await a.quit();
  a.start();
  await a.untilStatus("Synced(Some(");
  await b.run("sync now");
  await b.untilSetting("new_window_page", "example.com/21");
  done("the keychain is asked once, and nothing is lost if it refuses");

  const themes = await a.setting("saved_themes");
  await a.quit();
  const { success } = await new Deno.Command("sqlite3", {
    args: [`${a.folder}/Tees.sqlite`, "update sync_items set value = '{' where id = 'ad_blocker'"],
  }).output();
  assert(success);
  a.start();
  await b.run("setting search_engine Kagi");
  await b.run("sync now");
  await a.run("sync now");
  await a.untilStatus("Unreadable");
  assertEquals(await a.setting("saved_themes"), themes);
  await a.run("sync logout");
  await a.step("code", `${EMAIL} 123456`);
  await a.step("unlock", PASSWORDS[0]);
  assertEquals(await a.step("begin", ALL), "Ok(())");
  await a.untilStatus("Synced(Some(");
  assertEquals(await a.setting("saved_themes"), themes);
  done("a Mac that cannot read what it tracks keeps its settings, and can log in again");
}

async function changesToTheAccount(setup: Setup) {
  const { server, a, b, secrets } = setup;
  await join(setup);
  await a.untilStatus("Synced");
  await b.untilStatus("Synced");
  await server.mark();
  await a.run("setting new_window_page https://example.com/22");
  await a.run("sync now");
  await a.until("sent", async () => {
    const { accounts } = await server.dump();
    return (await a.status()).startsWith("Synced") && accounts.length === 1;
  });
  await a.untilStatus("Synced");
  await server.rewind();
  const old = JSON.stringify(await server.dump());
  await a.run("setting new_window_page https://example.com/23");
  await a.untilStatus("OlderServer");
  await sleep(2500);
  assertEquals(JSON.stringify(await server.dump()), old);
  await a.run("sync send");
  await a.untilStatus("Synced");
  await b.run("sync now");
  await b.untilSetting("new_window_page", "example.com/23");
  done("a server that went back is noticed and changes nothing by itself");

  const other = keepCode(secrets, await a.step("others", PASSWORDS[1] + " new"));
  await b.run("sync now");
  await b.until("shut out", async () =>
    ["LogInAgain", "NewPassword"].includes(await b.status()));
  await b.step("code", `${EMAIL} 123456`);
  assertEquals(await b.step("unlock", PASSWORDS[0]), "Err(Secret(WrongSecret))");
  const oldCode = secrets.find((secret) => /^[0-9A-Z]{26}$/.test(secret));
  assertEquals(await b.step("recover", `${oldCode} ${PASSWORDS[0]}`), "Err(Secret(WrongSecret))");
  assertEquals(await b.step("startover"), "Ok(())");
  assertEquals(await b.step("finishstartover"), "Err(Stop(Server(TooEarly)))");
  assertEquals(await a.step("keep"), "Ok(())");
  assertEquals((await server.dump()).accounts[0].start_over_at, null);
  assertEquals(await b.step("recover", `${other} ${PASSWORDS[0]}`), "Ok(())");
  assertEquals(await b.step("begin"), "Ok(())");
  await b.untilStatus("Synced");
  await b.run("setting new_window_page https://example.com/24");
  await sleep(2500);
  await b.untilStatus("Synced");
  await a.run("sync now");
  await a.untilSetting("new_window_page", "example.com/24");
  done("logging out the others works, and the recovery code lets one back in");

  assertEquals(await a.step("delete"), "Ok(())");
  assertEquals(await a.status(), "Off");
  assertEquals((await server.dump()).accounts, []);
  assert((await a.setting("saved_themes")).includes(THEME));
  await b.run("sync now");
  await b.untilStatus("LogInAgain");
  done("deleting the account keeps what is on the Macs");
}

/** The saved logins of a Mac, as `site username password`, and the earlier ones. */
const vault = (mac: Mac) => mac.ask("vault", "vault ");

async function untilVault(mac: Mac, expected: string) {
  await mac.run("sync now");
  await mac.until(expected, async () => (await vault(mac)) === expected);
}

/** Send what a Mac has. */
async function send(mac: Mac, server: PretendServer) {
  const before = server.requests.filter((request) => request.includes("put_records")).length;
  await mac.run("sync now");
  await mac.until("sent", () =>
    Promise.resolve(
      server.requests.filter((request) => request.includes("put_records")).length > before,
    ));
  await mac.untilStatus("Synced(Some(");
}

async function passwords(setup: Setup) {
  const { server, a, b, secrets } = setup;
  const logins = ["pw-one", "pw-two", "pw-three", "pw-four", "bank.example", "shop.example"];
  secrets.push(...logins);
  assertEquals(await a.ask("keep bank.example ana pw-one", "keep "), "Ok(())");
  await join(setup);
  await a.untilStatus("Synced(Some(");
  const count = (await server.dump()).records.length;
  assertEquals(await a.step("choose", WITH_PASSWORDS), "Ok(())");
  await a.until("sent", async () => (await server.dump()).records.length > count);
  await b.run("sync now");
  await sleep(1000);
  assertEquals(await vault(b), "[] earlier []");
  done("passwords stay on a Mac until they are switched on there");

  assertEquals(await b.step("choose", WITH_PASSWORDS), "Ok(())");
  await untilVault(b, "[bank.example ana pw-one] earlier []");
  assertEquals(await b.ask("logins", "logins "), "bank.example ana");
  await b.run("keep shop.example ana pw-two");
  await b.run("keep bank.example ana pw-three");
  await send(b, server);
  await untilVault(
    a,
    "[bank.example ana pw-three, shop.example ana pw-two] earlier [bank.example ana pw-one]",
  );
  await a.run("forget shop.example ana");
  await send(a, server);
  await untilVault(
    b,
    "[bank.example ana pw-three] earlier [shop.example ana pw-two]",
  );
  done("saving, changing and deleting logins gets to the other Mac, which keeps what was there");

  // Both change the same login without knowing of each other, and the later one wins.
  server.isOffline = true;
  await a.run("keep bank.example ana pw-one");
  await sleep(50);
  await b.run("keep bank.example ana pw-four");
  server.isOffline = false;
  for (const mac of [a, b, a]) {
    await mac.run("sync now");
    await mac.untilStatus("Synced(Some(");
    await sleep(300);
  }
  await a.until("the same", async () => (await vault(a)).startsWith("[bank.example ana pw-four]"));
  assert((await vault(b)).startsWith("[bank.example ana pw-four]"));
  done("the later change wins");

  await b.quit();
  b.start({ T_SHIRT_TEST_KEYCHAIN: "refuse passwords" });
  await b.untilStatus("Locked");
  await a.run("keep new.example ana pw-two");
  await send(a, server);
  await b.run("setting new_window_page https://example.com/30");
  await sleep(2500);
  assertEquals(await b.status(), "Locked");
  await b.quit();
  b.start();
  await b.until("there", async () => (await vault(b)).includes("new.example ana pw-two"));
  await a.run("sync now");
  await a.untilSetting("new_window_page", "example.com/30");
  done("a refused key stops the sync, and nothing is lost");

  for (const mac of [a, b]) {
    await mac.quit();
    for await (const file of Deno.readDir(mac.folder)) {
      if (!file.isFile) continue;
      const bytes = await Deno.readFile(`${mac.folder}/${file.name}`);
      const text = new TextDecoder("latin1").decode(bytes);
      for (const login of logins) {
        assert(!text.includes(login), `${login} is in ${file.name}`);
      }
    }
    mac.start();
  }
  done("no login is on the disk unencrypted");
}

/** Tees, notes and bookmarks, with the other Mac's sidebar open. */
async function tees(setup: Setup) {
  const { server, a, b, secrets } = setup;
  secrets.push("Holiday plans", "sunscreen");
  const outline = `${a.folder}/outline.md`;
  await join(setup);
  await Deno.writeTextFile(
    outline,
    "- Holiday plans\n  - [Hotel](https://example.com/hotel)\n- [Mail](https://example.com/mail)\n",
  );
  const sidebar = async (mac: Mac): Promise<string> =>
    JSON.parse(await mac.ask("tees", "tees "));
  const row = (mac: Mac, change: string) => mac.ask(`row ${change}`, "row ");
  const same = async (...parts: string[]) => {
    for (const mac of [a, b, a]) {
      await mac.run("sync now");
      await sleep(300);
      await mac.untilStatus("Synced(Some(");
    }
    await b.until("the same", async () => {
      const [ours, theirs] = [await sidebar(a), await sidebar(b)];
      return ours === theirs && parts.every((part) => ours.includes(part));
    });
  };
  await a.run(`import ${outline}`);
  await sleep(5500);
  assert(!(await sidebar(b)).includes("Holiday"));
  for (const mac of [a, b]) {
    assertEquals(await mac.step("choose", `${ALL},tees,bookmarks`), "Ok(())");
  }
  await same("Holiday plans", "hotel", "mail");
  done("Tees come over once both Macs chose them");

  // This is sent by itself, a while after the last change.
  assertEquals(await row(a, "name Mail|Post"), "done");
  await a.until("sent", async () => {
    await b.run("sync now");
    await sleep(500);
    return (await sidebar(b)).includes("Post");
  });
  assertEquals(await row(a, "into Post|Holiday plans"), "done");
  assertEquals(await row(b, "name Hotel|Our hotel"), "done");
  await same("Our hotel", "Post");
  done("moving and renaming on different Macs both count");

  // Somebody is writing a note while it changes on the other Mac.
  await a.run("menu NewNote");
  await a.run("note towels");
  await same("towels");
  await b.run("menu NewNote");
  server.isOffline = true;
  await a.run("note , sunscreen");
  await sleep(1500);
  server.isOffline = false;
  await same("sunscreen");
  done("notes get there while they are written");

  assertEquals(await row(a, "delete Holiday plans"), "done");
  await sleep(100);
  for (const mac of [a, b, a]) {
    await mac.run("sync now");
    await sleep(700);
  }
  assert(!(await sidebar(b)).includes("Our hotel"));
  await b.run("menu UndoDelete");
  await same("Our hotel", "Holiday plans");
  done("what another Mac deleted can be brought back");

  // Without a connection, and quitting before anything is sent.
  server.isOffline = true;
  await row(b, "name Post|Letters");
  await b.quit();
  server.isOffline = false;
  b.start();
  await b.untilStatus("Synced(Some(");
  await same("Letters");
  done("changes from before quitting are not lost");
}

/** The server or the network fails at the worst moments. */
async function failures(setup: Setup) {
  const { server, a, b, secrets } = setup;
  server.failing = { path: "/rest/v1/accounts", isDone: false };
  assertEquals(await a.step("code", `${EMAIL} 123456`), "Err(Stop(Server(Unavailable)))");
  // The code was used up, and the login goes on without another.
  const verified = () => server.requests.filter((request) => request.includes("verify")).length;
  const before = verified();
  assertEquals(await a.step("code", `${EMAIL} 123456`), "Ok(New)");
  assertEquals(verified(), before);
  done("an account that could not be read does not use up the code");

  keepCode(secrets, await a.step("create", PASSWORDS[0]));
  server.failing = { path: "/rpc/create_account", isDone: false };
  assertEquals(await a.step("begin", ALL), "Err(Stop(Server(Unavailable)))");
  server.failing = { path: "/rpc/create_account", isDone: true };
  assertEquals(await a.step("begin", ALL), "Ok(())");
  await a.untilStatus("Synced(Some(");
  done("making the account can be tried again, and a lost answer does no harm");

  await b.step("code", `${EMAIL} 123456`);
  await b.step("unlock", PASSWORDS[0]);
  assertEquals(await b.step("begin", ALL), "Ok(())");
  await shareTheme(setup);
  await b.run("setting search_engine Kagi");
  await send(b, server);
  await a.run("sync now");
  await a.untilSetting("search_engine", "Kagi");

  // Start over on B. A still has the numbers of the old account.
  await b.run("sync logout");
  await b.step("code", `${EMAIL} 123456`);
  assertEquals(await b.step("startover"), "Ok(())");
  await server.db.run("update accounts set start_over_at = 1000");
  assertEquals(await b.step("finishstartover"), "Ok(())");
  keepCode(secrets, await b.step("create", PASSWORDS[1]));
  assertEquals(await b.step("begin", ALL), "Ok(())");
  await b.untilStatus("Synced(Some(");
  for (let page = 0; page < 3; page++) {
    await b.run(`setting new_window_page https://example.com/${40 + page}`);
    await send(b, server);
  }
  await a.run("sync now");
  await a.untilStatus("NewPassword");
  await a.step("code", `${EMAIL} 123456`);
  assertEquals(await a.step("unlock", PASSWORDS[1]), "Ok(())");
  assertEquals(await a.step("begin", ALL), "Ok(())");
  await a.untilStatus("Synced(Some(");
  await a.untilSetting("new_window_page", "example.com/42");
  done("a Mac from before starting over joins the new account");

  // Another account on the same Mac ends the session with the first.
  const other = "ben@example.com";
  const sessions = () => new Set([...server.access.keys()].map((t) => server.sessionOf.get(t)));
  const old = sessions();
  assertEquals(await a.step("code", `${other} 123456`), "Ok(New)");
  keepCode(secrets, await a.step("create", PASSWORDS[0]));
  assertEquals(await a.step("begin", ALL), "Ok(())");
  await a.untilStatus("Synced(Some(");
  await a.until("logged out", () =>
    Promise.resolve([...old].filter((session) => sessions().has(session)).length < old.size));
  await b.run("sync now");
  await b.untilStatus("Synced(Some(");
  done("logging in with another address ends the old session");
}

const parts = [plainSyncing, sessions, changesToTheAccount, passwords, tees, failures];
const results = await Promise.allSettled(parts.map(part));
for (const result of results) {
  if (result.status === "rejected") console.error(result.reason);
}
if (results.some((result) => result.status === "rejected")) Deno.exit(1);
done("no secrets in the logs or on the server");

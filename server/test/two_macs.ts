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
      const key = await Deno.readFile(`${mac.folder}/sync key of a test`).catch(() => null);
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
  await a.until("renewed", () => Promise.resolve(a.count("keychain read") > 0));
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
  assertEquals(a.count("keychain read"), 1);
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

const parts = [plainSyncing, sessions, changesToTheAccount];
const results = await Promise.allSettled(parts.map(part));
for (const result of results) {
  if (result.status === "rejected") console.error(result.reason);
}
if (results.some((result) => result.status === "rejected")) Deno.exit(1);
done("no secrets in the logs or on the server");

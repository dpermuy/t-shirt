/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

// Goes through the Sync tab of the settings as a person would, with a pretend server. Needs the
// path of a build with the `automation` feature, and takes a folder for pictures of each step:
//
//     deno run -A --config server/deno.json server/test/sync_tab.ts path/to/t-shirt [pictures]

import { assert, assertEquals } from "@std/assert";
import { Mac, sleep } from "./mac.ts";
import { PretendServer } from "./pretend_server.ts";

const [APP, PICTURES] = Deno.args;
const EMAIL = "ana@example.com";
const PASSWORD = "orchid velvet canyon 41";
const NEW_PASSWORD = "granite walnut meadow 58";
const LOG_IN = "Already use T-Shirt on another Mac? Log In";
const done = (what: string) => console.log(`ok  ${what}`);

class Person {
  constructor(readonly mac: Mac) {}

  read(): Promise<string> {
    return this.mac.ask("read", "read ");
  }

  async sees(...parts: string[]): Promise<string> {
    let text = "";
    for (const end = Date.now() + 10_000; Date.now() < end; await sleep(50)) {
      text = await this.read();
      if (parts.every((part) => text.includes(part))) return text;
    }
    throw new Error(`${this.mac.name} does not see “${parts.join("”, “")}” but: ${text}`);
  }

  /** Press a button, once it is there and on. */
  async press(title: string) {
    await this.mac.until(`able to press “${title}”`, async () =>
      (await this.read()).split(" | ").includes(`[${title}]`));
    await this.mac.run(`press ${title}`);
  }

  /** Press the first button of a dialog. */
  async agree(question: string) {
    await this.mac.until("asked", async () =>
      (await this.mac.ask("dialog", "dialog ")).includes(question));
    await this.mac.run("sheet 0");
  }

  /** Type into the field that has the keyboard, and press Return. */
  async type(...texts: string[]) {
    for (const [index, text] of texts.entries()) {
      if (index > 0) await this.mac.run("key tab");
      await this.mac.run(`type ${text}`);
    }
    await this.mac.run("key return");
  }

  async picture(name: string) {
    if (!PICTURES) return;
    for (const theme of ["Default", "Blake", "Michael"]) {
      await this.mac.run(`theme ${theme}`);
      await sleep(150);
      await this.mac.ask(`shot ${PICTURES}/${name}-${theme}.png`, "shot ");
    }
    await this.mac.run("theme Default");
  }

  async open() {
    await this.mac.run("synctab");
    await this.sees("Keep settings and themes the same");
  }

  async logIn() {
    await this.type(EMAIL);
    await this.sees("Check your email");
    await this.type("123 456");
  }
}

async function part(test: (server: PretendServer, a: Person, b: Person) => Promise<void>) {
  const folder = await Deno.makeTempDir();
  const server = await PretendServer.start();
  const macs = ["A", "B"].map((name) => new Mac(APP, name, server.url, `${folder}/${name}`));
  try {
    for (const mac of macs) {
      mac.start({ T_SHIRT_TEST_AUTH: "allow" });
      await mac.run("resize 1000 720");
    }
    const [a, b] = macs.map((mac) => new Person(mac));
    await a.sees("01 / 05", `[${LOG_IN}]`);
    if (test === turningItOn) {
      await a.picture("start");
      await a.mac.run("hover 400 668");
      await a.picture("start-hovered");
    }
    await a.press("Skip");
    await b.press(LOG_IN);
    await b.sees("Keep settings and themes the same");
    await b.mac.run("menu Delete");
    await test(server, a, b);
  } finally {
    await Promise.all(macs.map((mac) => mac.quit().catch(() => {})));
    await server.stop();
    await Deno.remove(folder, { recursive: true });
  }
}

async function turningItOn(server: PretendServer, a: Person, b: Person) {
  await a.mac.run("menu Sync");
  await a.sees("Keep settings and themes the same");
  await a.picture("email");
  await a.type("nonsense");
  await a.sees("This is not an email address.");
  await a.press("General");
  await a.press("Sync");
  await a.sees("<0 letters>");
  await a.type("unsent@example.com");
  await a.sees("The code could not be sent. Try again in a while.");
  await a.mac.run("menu Select All");
  await a.type(` ${EMAIL.toUpperCase()}`);
  await a.sees("Check your email", EMAIL);
  await a.picture("code");
  await a.press("Send Again");
  await a.sees("Wait a minute");
  await a.type("000000");
  await a.sees("This code is wrong or too old.");
  await a.mac.run("key escape");
  await a.sees("Keep settings and themes the same");
  await a.sees("you agree to the terms and the privacy policy", "[Terms]", "[Privacy Policy]");
  await a.picture("email");
  await a.press("Continue");
  await a.sees("Check your email");
  await a.type("123 456");
  await a.sees("Create a sync password");
  done("logging in, with typing mistakes");

  await a.type("short", "short");
  await a.sees("Use at least 12 characters.");
  await a.press("Back");
  await a.sees("Keep settings and themes the same");
  await a.press("Continue");
  await a.type("123456");
  await a.sees("Create a sync password");
  await a.type(PASSWORD, PASSWORD + "2");
  await a.sees("The two passwords are different.");
  await a.press("Suggest One");
  const suggested = (await a.sees("Remember this")).match(/write it down: +([a-z -]+)/)?.[1].trim();
  assertEquals(suggested?.split(" ").length, 5);
  await a.picture("create");
  await a.press("Turn On Sync");
  await a.sees("Keep your recovery code");
  await a.picture("recovery");
  await a.press("Skip");
  await a.sees("What do you want to sync on this Mac?", "[Start Syncing]");
  await a.picture("choose");
  for (const name of ["Settings", "Themes", "Shortcuts", "Site lists"]) {
    await a.press(name);
  }
  await a.sees("[Start Syncing] (off)");
  await a.press("Themes");
  await a.press("Settings");
  assertEquals((await server.dump()).accounts, []);
  await a.press("Start Syncing");
  await a.sees(EMAIL, "Synced just now", "[Delete Account…]");
  assert(!(await a.read()).includes("[Undo]"));
  await a.picture("overview");
  done("a new account");

  await b.mac.run("setting search_engine Ecosia");
  await a.mac.run("setting search_engine DuckDuckGo");
  await a.press("Sync Now");
  await a.sees("Synced just now");
  await b.open();
  await b.logIn();
  await b.sees("Type your sync password");
  await b.picture("unlock");
  await b.type("wrong password");
  await b.sees("This is not the sync password.");
  await b.press("Forgot It?");
  const forgot = await b.sees("Forgot your sync password?");
  assert(!forgot.includes("Use Recovery Code"), "the code was skipped");
  await b.picture("forgot");
  await b.press("Back");
  await b.sees("Type your sync password");
  await b.type(suggested!);
  await b.sees("What do you want to sync on this Mac?");
  await b.press("Start Syncing");
  await b.sees("Synced just now", "[Undo]");
  await b.mac.untilSetting("search_engine", "DuckDuckGo");
  await b.picture("joined");
  await b.press("Undo");
  await b.sees("Keep settings and themes the same");
  await b.mac.untilSetting("search_engine", "Ecosia");
  assertEquals(await b.mac.status(), "Off");
  assertEquals(await a.mac.setting("search_engine"), '"DuckDuckGo"');
  done("another Mac, and undoing that");
}

async function givingUp(server: PretendServer, a: Person, b: Person) {
  const steps: [string, (person: Person) => Promise<unknown>][] = [
    ["Check your email", (person) => person.type(EMAIL)],
    ["Create a sync password", (person) => person.type("123456")],
    ["Keep your recovery code", (person) => person.type(PASSWORD, PASSWORD)],
    ["What do you want to sync", (person) => person.press("Continue")],
  ];
  for (let count = 1; count <= steps.length; count++) {
    await a.open();
    for (const [text, action] of steps.slice(0, count)) {
      await action(a);
      await a.sees(text);
    }
    await a.mac.run("menu Delete");
    await a.mac.until("closed", async () => !(await a.read()).includes("[Appearance]"));
    assertEquals(await a.mac.status(), "Off");
  }
  done("closing the settings at any step gives up");

  await b.open();
  for (const [text, action] of steps) {
    await action(b);
    await b.sees(text);
  }
  await b.mac.quit();
  b.mac.start({ T_SHIRT_TEST_AUTH: "allow" });
  assertEquals(await b.mac.status(), "Off");
  assertEquals(await server.dump(), { accounts: [], records: [] });
  await a.mac.until("logged out", () => Promise.resolve(server.access.size <= 1));
  done("quitting before Start Syncing leaves nothing");
}

/** Without a server, nothing says that there is a sync. */
async function hidden(_: PretendServer, a: Person) {
  await a.mac.quit();
  await Deno.remove(a.mac.folder, { recursive: true });
  a.mac.start({ T_SHIRT_SYNC_URL: "" });
  const walkthrough = await a.sees("01 / 05");
  assert(!walkthrough.includes(LOG_IN));
  await a.press("Skip");
  await a.mac.run("menu Sync");
  await a.mac.run("menu Settings");
  assert(!(await a.sees("[Appearance]")).includes("[Sync]"));
  await a.press("Shortcuts");
  assert(!(await a.sees("Move Tee Down")).includes("Sync…"));
  done("no sign of sync without a server");
}

async function managing(server: PretendServer, a: Person, b: Person) {
  await a.open();
  await a.logIn();
  await a.sees("Create a sync password");
  await a.type(PASSWORD, PASSWORD);
  await a.sees("Keep your recovery code");
  await a.press("Continue");
  await a.sees("What do you want to sync");
  await a.press("Start Syncing");
  await a.sees("Synced just now");
  for (const name of ["Settings", "Themes", "Shortcuts", "Site lists"]) await a.press(name);
  await a.sees("Sync is paused. Nothing is switched on.");
  await a.picture("paused");
  for (const name of ["Settings", "Themes", "Shortcuts", "Site lists"]) await a.press(name);
  await a.sees("Synced just now");
  await a.mac.ask("keep bank.example ana pw-one", "keep ");
  const count = async () => (await server.dump()).records.length;
  const before = await count();
  await a.press("Passwords");
  await a.mac.until("sent", async () => await count() === before + 2);
  await a.picture("with-passwords");
  await a.press("Passwords");
  await a.mac.ask("keep bank.example ana pw-two", "keep ");
  await a.press("Sync Now");
  await a.sees("Synced just now");
  assertEquals(await count(), before + 2);
  done("switches, also for passwords");

  await a.press("Change Sync Password…");
  await a.sees("Change your sync password");
  await a.type(NEW_PASSWORD, NEW_PASSWORD);
  await a.sees("Your sync password was changed.", "[Sync Now]");
  await a.press("New Recovery Code…");
  const code = (await a.sees("Keep your recovery code")).match(/[0-9A-Z]{5}(-[0-9A-Z]+){4}/)?.[0];
  assert(code);
  await a.press("Done");
  await b.open();
  await b.logIn();
  await b.sees("Type your sync password");
  await b.type(PASSWORD);
  await b.sees("This is not the sync password.");
  await b.press("Forgot It?");
  await b.press("Use Recovery Code");
  await b.sees("Type your recovery code");
  await b.type(code.toLowerCase());
  await b.sees("Create a new sync password");
  await b.type(PASSWORD, PASSWORD);
  await b.sees("What do you want to sync");
  await b.press("Start Syncing");
  await b.sees("Synced just now");
  done("a new password, and the recovery code");

  await a.press("Log Out Other Macs…");
  await a.sees("Log out other Macs");
  await a.picture("others");
  await a.type(NEW_PASSWORD, NEW_PASSWORD);
  await a.sees("Keep your recovery code");
  await a.press("Done");
  await a.sees("Synced just now");
  await b.mac.run("setting search_engine Ecosia");
  await b.press("Sync Now");
  await b.sees("[Log In]");
  await b.picture("log-in-again");
  await b.press("Log In");
  await b.sees("Keep settings and themes the same", "[Back]");
  await b.press("Continue");
  await b.sees("Check your email");
  await b.type("123456");
  await b.sees("Type your sync password");
  await b.type(NEW_PASSWORD);
  await b.sees("Synced just now", "[Delete Account…]");
  await a.press("Sync Now");
  await a.mac.untilSetting("search_engine", "Ecosia");
  done("logging out other Macs, and back in");

  await b.press("Log Out");
  await b.sees("Keep settings and themes the same");
  await b.logIn();
  await b.press("Forgot It?");
  await b.press("Start Over…");
  await b.agree("in a week?");
  await b.sees("You can finish starting over on");
  await b.picture("starting-over");
  await a.press("Sync Now");
  await a.sees("Somebody asked to delete the synced copy.");
  await a.picture("warning");
  await a.press("Keep My Data");
  await a.mac.until("kept", async () => !(await a.read()).includes("Somebody asked"));
  assertEquals((await server.dump()).accounts[0].start_over_at, null);
  done("starting over, and stopping that");

  await a.press("Delete Account…");
  await a.agree("Delete your sync account?");
  await a.sees("Keep settings and themes the same");
  assertEquals(await server.dump(), { accounts: [], records: [] });
  assertEquals(await a.mac.setting("search_engine"), '"Ecosia"');
  done("deleting the account");
}

/** Have both sync without going through the tab. */
async function join(a: Person, b: Person) {
  await a.mac.step("code", `${EMAIL} 123456`);
  await a.mac.step("create", PASSWORD);
  assertEquals(await a.mac.step("begin", "settings,themes,shortcuts,sites"), "Ok(())");
  await a.mac.untilStatus("Synced(Some(");
  await b.mac.step("code", `${EMAIL} 123456`);
  await b.mac.step("unlock", PASSWORD);
  assertEquals(await b.mac.step("begin", "settings,themes,shortcuts,sites"), "Ok(())");
  await b.mac.untilStatus("Synced(Some(");
}

async function passwords(server: PretendServer, a: Person, b: Person) {
  // Whoever is not the owner of the Mac cannot switch them on.
  await a.mac.quit();
  a.mac.start({ T_SHIRT_TEST_AUTH: "refuse" });
  await a.mac.ask("keep bank.example ana pw-one", "keep ");
  await join(a, b);
  const count = (await server.dump()).records.length;
  await a.mac.run("synctab");
  await a.press("Passwords");
  await sleep(500);
  await a.press("Sync Now");
  await a.sees("Synced just now");
  assertEquals((await server.dump()).records.length, count);
  done("passwords are only synced by the owner of the Mac");

  await a.mac.quit();
  a.mac.start({ T_SHIRT_TEST_AUTH: "allow" });
  await a.mac.run("resize 1000 720");
  await a.mac.untilStatus("Synced(Some(");
  const sync = async (...macs: Mac[]) => {
    for (const mac of macs) {
      await mac.run("sync now");
      await sleep(700);
      await mac.untilStatus("Synced(Some(");
    }
  };
  for (const mac of [a.mac, b.mac]) {
    await mac.step("choose", "settings,themes,shortcuts,sites,passwords");
  }
  await a.mac.ask("keep shop.example ana pw-two", "keep ");
  await sync(a.mac, b.mac);
  const shown = () => b.mac.ask("passwords", "passwords ");
  const until = (part: string) => b.mac.until(part, async () => (await shown()).includes(part));
  await b.mac.run("passwords open");
  await until("rows=[bank.example|ana");
  await a.mac.ask("keep bank.example ana pw-three", "keep ");
  await a.mac.run("forget shop.example ana");
  await sync(a.mac, b.mac);
  await until("bank.example|ana changed");
  await until("shop.example|ana deleted");
  await b.sees("[Use Again]");
  await b.picture("password-changed");
  await b.press("Use Again");
  await b.mac.until("back", async () =>
    (await b.mac.ask("vault", "vault ")).startsWith("[bank.example ana pw-one] "));
  await b.mac.run("passwords select 1");
  await b.sees("Another Mac deleted this login.", "[Restore]");
  await b.picture("password-deleted");
  await b.press("Restore");
  await sync(b.mac, a.mac);
  await a.mac.until("back", async () =>
    (await a.mac.ask("vault", "vault ")).startsWith(
      "[bank.example ana pw-one, shop.example ana pw-two]",
    ));
  done("a password that another Mac changed or deleted can be used again");
}

async function recoveryCodes(server: PretendServer, a: Person, b: Person) {
  await join(a, b);
  const seeCode = async () => {
    const text = await a.sees("Keep your recovery code");
    const code = text.match(/[0-9A-Z]{5}(-[0-9A-Z]+){4}/)?.[0];
    assert(code);
    return code;
  };
  const works = async (code: string) => {
    await b.mac.step("code", `${EMAIL} 123456`);
    const plain = code.replaceAll("-", "");
    assertEquals(await b.mac.step("recover", `${plain} ${PASSWORD}`), "Ok(())");
  };
  await a.mac.run("synctab");
  await a.sees("[New Recovery Code…]");

  // The settings are closed while the server makes it so.
  server.answerTime = 1000;
  await a.press("New Recovery Code…");
  await sleep(300);
  await a.mac.run("menu Delete");
  await sleep(1500);
  await a.mac.run("synctab");
  const first = await seeCode();
  // It is not gone before somebody says so.
  await a.mac.run("menu Delete");
  await a.mac.run("synctab");
  assertEquals(await seeCode(), first);
  await a.press("Done");
  await a.sees("[New Recovery Code…]");
  await a.mac.run("menu Delete");
  await a.mac.run("synctab");
  await a.sees("[New Recovery Code…]");
  server.answerTime = 0;
  await works(first);
  done("a recovery code waits until the settings are open again");

  // The tab is made again meanwhile.
  server.answerTime = 1000;
  await a.press("New Recovery Code…");
  await sleep(300);
  await a.press("General");
  await a.press("Sync");
  const second = await seeCode();
  assert(second !== first);
  await a.press("Done");
  server.answerTime = 0;
  await a.press("New Recovery Code…");
  const third = await seeCode();
  await a.press("Done");
  await works(third);
  done("looking at another tab does not lose it, and buttons still work");

  await a.mac.quit();
  a.mac.start({ T_SHIRT_TEST_AUTH: "allow", T_SHIRT_TEST_KEYCHAIN: "refuse to write" });
  await a.mac.untilStatus("Synced(Some(");
  await a.mac.run("synctab");
  await a.press("Log Out Other Macs…");
  await a.sees("Log out other Macs");
  await a.type(PASSWORD, PASSWORD);
  await a.sees("macOS did not let T-Shirt use its keychain.");
  await a.press("Back");
  await works(await seeCode());
  done("nor does a keychain that refuses");
}

async function lists(server: PretendServer, a: Person, b: Person) {
  await a.mac.run('setting excluded_sites ["a.example"]');
  await b.mac.run('setting excluded_sites []');
  await join(a, b);
  const records = async () => (await server.dump()).records.length;
  const syncBoth = async (from: Person, to: Person, site: string) => {
    await from.mac.run("sync now");
    await from.mac.untilStatus("Synced(Some(");
    await to.mac.run("sync now");
    await to.mac.untilSetting("excluded_sites", site);
  };
  await a.mac.run("menu Settings");
  await a.press("Links");
  await a.sees("{a.example}");
  const before = await records();
  await a.mac.run("typeinlist");
  await a.mac.run("key return");
  await a.mac.run("type news.exa");
  await sleep(2500);
  await b.mac.run('setting excluded_sites ["a.example", "b.example"]');
  await syncBoth(b, a, "b.example");
  await a.mac.run("type mple.org");
  await a.press("General");
  await a.mac.untilSetting("excluded_sites", "news.example.org");
  await a.mac.untilSetting("excluded_sites", "b.example");
  await syncBoth(a, b, "news.example.org");
  await b.mac.untilSetting("excluded_sites", "b.example");
  assertEquals(await records() - before, 2);
  done("typing a site stores one, and leaves those of other Macs");

  await a.press("Links");
  await a.sees("b.example", "news.example.org}");
  await b.mac.run('setting excluded_sites ["a.example", "c.example"]');
  await syncBoth(b, a, "c.example");
  await a.sees("{a.example c.example}");
  done("the list shows what other Macs change");

  await a.mac.run("typeinlist");
  await a.mac.run("key return");
  await a.mac.run("type closed.example");
  await a.sees("closed.example}");
  await a.mac.run("menu Delete");
  await a.mac.untilSetting("excluded_sites", "closed.example");
  await a.mac.run("menu Settings");
  await a.sees("closed.example}");
  await a.mac.run("typeinlist");
  await a.mac.run("key return");
  await a.mac.run("type window.example");
  await a.sees("window.example}");
  await a.mac.run("resignkey");
  await a.mac.untilSetting("excluded_sites", "window.example");
  await a.mac.run("typeinlist");
  await a.mac.run("key return");
  await a.mac.run("type quit.example");
  await a.sees("quit.example}");
  await a.mac.quit();
  a.mac.start();
  await a.mac.untilSetting("excluded_sites", "quit.example");
  assertEquals(
    await a.mac.setting("excluded_sites"),
    '["a.example","c.example","closed.example","window.example","quit.example"]',
  );
  done("closing the settings, another window and quitting save what was typed");
}

const parts = [turningItOn, givingUp, managing, hidden, passwords, recoveryCodes, lists];
const results = await Promise.allSettled(parts.map(part));
for (const result of results) {
  if (result.status === "rejected") console.error(result.reason);
}
Deno.exit(results.some((result) => result.status === "rejected") ? 1 : 0);

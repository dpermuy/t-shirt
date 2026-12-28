/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

import { TextLineStream } from "@std/streams/text-line-stream";

export const sleep = (time: number) => new Promise((done) => setTimeout(done, time));

/** The app with a folder of its own, driven through its automation commands. */
export class Mac {
  private child!: Deno.ChildProcess;
  private input!: WritableStreamDefaultWriter<Uint8Array>;
  private reading: Promise<void>[] = [];
  private lines: string[] = [];
  /** Everything that was logged since the first start. */
  log = "";

  constructor(
    readonly app: string,
    readonly name: string,
    readonly url: string,
    readonly folder: string,
  ) {}

  start(environment: Record<string, string> = {}) {
    this.child = new Deno.Command(this.app, {
      env: { T_SHIRT_DATA: this.folder, T_SHIRT_SYNC_URL: this.url, ...environment },
      stdin: "piped",
      stdout: "piped",
      stderr: "piped",
    }).spawn();
    this.lines = [];
    this.input = this.child.stdin.getWriter();
    const read = async (stream: ReadableStream<Uint8Array>, use: (line: string) => void) => {
      const lines = stream.pipeThrough(new TextDecoderStream()).pipeThrough(new TextLineStream());
      for await (const line of lines) use(line);
    };
    this.reading = [
      read(this.child.stdout, (line) => this.lines.push(line)),
      read(this.child.stderr, (line) => this.log += line + "\n"),
    ];
  }

  async run(command: string) {
    await this.input.write(new TextEncoder().encode(command + "\n"));
  }

  /** Run a command and get the rest of the line that starts with `prefix`. */
  async ask(command: string, prefix: string, patience = 15_000): Promise<string> {
    const from = this.lines.length;
    await this.run(command);
    for (const end = Date.now() + patience; Date.now() < end; await sleep(20)) {
      const line = this.lines.slice(from).find((line) => line.startsWith(prefix));
      if (line) return line.slice(prefix.length).trim();
    }
    throw new Error(`${this.name}: no answer to “${command.split(" ").slice(0, 2).join(" ")}”`);
  }

  step(name: string, value = ""): Promise<string> {
    return this.ask(`sync ${name} ${value}`.trim(), `sync ${name} `);
  }

  setting(name: string): Promise<string> {
    return this.ask(`setting ${name}`, `setting ${name} `);
  }

  status(): Promise<string> {
    return this.ask("sync status", "sync status ");
  }

  count(line: string): number {
    return this.lines.filter((other) => other === line).length;
  }

  async until(what: string, check: () => Promise<boolean>, patience = 15_000) {
    for (const end = Date.now() + patience; Date.now() < end; await sleep(100)) {
      if (await check()) return;
    }
    throw new Error(`${this.name}: still not ${what}; ${await this.status()}\n${this.log}`);
  }

  untilStatus(status: string): Promise<void> {
    return this.until(status, async () => (await this.status()).startsWith(status));
  }

  untilSetting(name: string, part: string, patience?: number): Promise<void> {
    const check = async () => (await this.setting(name)).includes(part);
    return this.until(`${name} ${part}`, check, patience);
  }

  async quit() {
    await this.run("quit");
    const end = setTimeout(() => this.child.kill(), 10_000);
    await this.child.status;
    clearTimeout(end);
    await Promise.all(this.reading);
    await this.input.close().catch(() => {});
  }
}

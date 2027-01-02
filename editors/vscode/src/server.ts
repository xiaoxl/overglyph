import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { createInterface } from "node:readline";

import type { Event, Request } from "./protocol";

/** Runs `quicktex serve`, which ends by itself, with all its engines, when its input is closed. */
export class Server {
    private readonly child: ChildProcessWithoutNullStreams;
    private closing = false;

    /** `gone` is called if it ends without having been asked to, or can't be started. */
    constructor(program: string, each: (event: Event) => void, log: (line: string) => void, gone: (why: string) => void) {
        this.child = spawn(program, ["serve"], { windowsHide: true });
        let over = false;
        const end = (why: string) => {
            if (!over && !this.closing) {
                gone(why);
            }
            over = true;
        };
        this.child.on("error", (error) => end(error.message));
        this.child.on("exit", (code, signal) => end(`exit ${code ?? signal}`));
        // Writing to a program that has just ended; "exit" says so
        this.child.stdin.on("error", () => {});
        createInterface({ input: this.child.stdout }).on("line", (line) => {
            if (!this.closing) {
                each(JSON.parse(line) as Event);
            }
        });
        createInterface({ input: this.child.stderr }).on("line", log);
    }

    say(request: Request): void {
        this.child.stdin.write(`${JSON.stringify(request)}\n`);
    }

    /** Resolves once it is gone. */
    close(): Promise<void> {
        this.closing = true;
        if (this.child.exitCode !== null || this.child.pid === undefined) {
            return Promise.resolve();
        }
        const gone = new Promise<void>((resolve) => this.child.once("exit", () => resolve()));
        this.child.stdin.end();
        return gone;
    }
}

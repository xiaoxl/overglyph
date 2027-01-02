// What `quicktex serve` understands and says; described in crates/quicktex-cli/src/message.rs.

export interface Place {
    path: string;
    root?: string;
    main?: string;
}

export interface Settings {
    engine: string;
    out: string;
    tex: string;
    cache: string;
    live: boolean;
    standby: boolean;
    standby_edit: boolean;
    standby_save: boolean;
    standby_minutes: number;
}

export type Request =
    | { settings: Settings }
    | { changed: Place & { text: string } }
    | { discarded: { path: string } }
    | { saved: Place & { auto: boolean } }
    | { build: Place & { full: boolean } }
    | { stop: object }
    | { typeset: { id: number } & object }
    | { report: object };

export interface Problem {
    level: "error" | "warning" | "layout";
    message: string;
    file: string | null;
    line: number | null;
}

export interface Result {
    event: "result";
    main: string;
    live: boolean;
    ok: boolean;
    last: boolean;
    pdf: string | null;
    log: string | null;
    problems: Problem[];
    seconds: number;
    why: string | null;
    usual: number | null;
}

export interface Held {
    event: "held";
    main: string;
    file: string | null;
    line: number | null;
    open: string | null;
    message: string | null;
}

export interface Off {
    event: "off";
    main: string | null;
    why: string;
    file?: string;
    line?: number;
}

/** What a stand-in asked for was done, or has to be done by the real engine. */
export interface Typeset {
    event: "typeset";
    id: number;
    done: boolean;
    again: boolean;
    document: string | null;
    pdf: string | null;
    seconds: number;
    why: string | null;
}

export type Event =
    | { event: "ready"; version: string }
    | { event: "started"; main: string; live: boolean }
    | { event: "waiting"; what: string | null; seconds?: number; busy: boolean }
    | Result
    | Held
    | Off
    | Typeset
    | { event: "failed"; why: string; message: string }
    | { event: "idle" }
    | { event: "report"; text: string };

import * as path from "node:path";
import * as vscode from "vscode";

import { holds } from "./faults";
import type { Held, Off, Result, Typeset } from "./protocol";

const { t } = vscode.l10n;

/** What is going on, in the status bar. */
export class Status implements vscode.Disposable {
    private readonly item = vscode.window.createStatusBarItem("quicktex", vscode.StatusBarAlignment.Left, 0);
    /** What it says when nothing is being done. */
    private rest = { text: "$(file-pdf) TeX", tip: t("Save to build") };

    constructor() {
        this.item.name = "QuickTeX";
        this.item.command = "quicktex.menu";
        this.reset();
    }

    dispose(): void {
        this.item.dispose();
    }

    show(shown: boolean): void {
        if (shown) {
            this.item.show();
        }
    }

    /** The last news in full. */
    get detail(): string {
        return this.rest.tip;
    }

    reset(): void {
        this.settle("$(file-pdf) TeX", t("Save to build"));
    }

    started(live: boolean): void {
        // While typing this would flicker all the time
        if (!live) {
            this.say("$(sync~spin) TeX", t("Building…"));
        }
    }

    waiting(what: string | null, seconds: number, busy: boolean): void {
        const time = Math.max(Math.ceil(seconds), 1);
        const reason = {
            rest: t("resting for {0} s", time),
            saved: t("building what was saved, {0} s", time),
            typing: t("waiting for a pause in typing, {0} s", time),
            engine: t("the engine is getting ready, {0} s", time),
            update: t("updating, {0} s", time),
        }[what ?? ""];
        if (!reason) {
            this.idle();
            return;
        }
        this.say(`$(watch) TeX ${reason}`, busy ? t("The computer is busy, so this takes longer.") : reason);
    }

    result(result: Result): void {
        const time = `${result.seconds.toFixed(result.seconds < 10 ? 1 : 0)} s`;
        const count = result.problems.filter((problem) => problem.level === "error").length;
        const done = result.live ? t("Updated in {0} while typing", time) : t("Built in {0}", time);
        const why = result.why ? t("{0}, by latexmk: {1}", done, reasons(result.why)) : done;
        const slow = result.usual ? t("{0}. Usually {1} s; the computer is busy.", why, result.usual.toFixed(1)) : why;
        this.settle(result.ok ? `$(check) TeX ${time}` : `$(error) TeX ${count || ""}`.trimEnd(), slow);
        if (!result.last && !result.live) {
            this.say(`$(sync~spin) TeX ${time}`, t("The PDF is there; the numbers are still being worked out."));
        }
    }

    /** LaTeX's part of what Quarto does. */
    quarto(made: Typeset): void {
        const time = `${made.seconds.toFixed(1)} s`;
        const done = t("Typeset for Quarto in {0}", time);
        this.settle(`$(check) TeX ${time}`, made.why ? t("{0}, by latexmk: {1}", done, reasons(made.why)) : done);
        this.item.show();
    }

    held(held: Held): void {
        const where = held.file && held.line ? ` ${path.basename(held.file)}:${held.line}` : "";
        this.settle(`$(edit) TeX${where}`, holds(held));
    }

    off(off: Off): void {
        const why = off.file ? `${path.basename(off.file)}:${off.line}` : "";
        const reason = {
            not_built: t("save or build the document once first"),
            no_main: t("no main file with \\documentclass was found"),
            first: t("one build has to succeed first"),
            settings: why ? t("only latexmk can build this, because of {0}", why) : t("only latexmk can build this"),
            elsewhere: t("another window or program is updating this document"),
            engine: t("the engine could not be used; save to build"),
            rendered: t("render it with Quarto once first"),
            code: t("its code or settings changed, or it has code; render it with Quarto"),
            quarto: t("this document can only be updated by rendering it with Quarto"),
            runs: t("the text runs other programs, which is only done after saving"),
        }[off.why];
        this.settle("$(save) TeX", t("Not updated while typing: {0}", reason ?? off.why));
    }

    failed(message: string): void {
        this.settle("$(error) TeX", message);
    }

    idle(): void {
        this.say(this.rest.text, this.rest.tip);
    }

    private settle(text: string, tip: string): void {
        this.rest = { text, tip };
        this.idle();
    }

    private say(text: string, tip: string): void {
        this.item.text = text;
        this.item.tooltip = tip;
    }
}

function reasons(why: string): string {
    const all: Record<string, string> = {
        asked: t("you asked for it"),
        first: t("first time"),
        settings: t("settings only latexmk understands"),
        changed: t("the preamble changed"),
        error: t("to check an error"),
        tools: t("the bibliography or index failed"),
        unfinished: t("the last build was not finished"),
        elsewhere: t("also open elsewhere"),
    };
    return all[why] ?? why;
}

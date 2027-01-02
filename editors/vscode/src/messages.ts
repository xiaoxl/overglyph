// What the PDF window and the extension say to each other. Files are numbers: their place in `files.names`, which are
// the names written in the SyncTeX data. Only the extension can tell which of them mean the same file.

export interface Opened {
    version: number;
    pdf: Uint8Array<ArrayBuffer>;
    sync: Uint8Array<ArrayBuffer> | null;
    /** If the .tex was generated: where its lines come from. */
    lines: Lines | null;
}

/** As written by `quicktex`, see crates/quicktex-cli/src/quarto.rs. */
export interface Lines {
    tex: string;
    files: string[];
    exact: number[];
    near: number[];
}

export type ToView =
    /** A new version of the PDF. */
    | { open: Opened }
    /** Open the search bar. VS Code gives keys to the editor too, so this one has to come from there. */
    | { search: object }
    /** Whether pages are dark in a dark theme. */
    | { dark: boolean }
    /** Mark what these source lines became, and bring it into view if `show`. Without files, nothing is marked any more. */
    | { mark: { files: number[]; from: number; to: number; show: boolean } }
    /** Mark and show the place nearest to this line. */
    | { show: { files: number[]; line: number } }
    /** The user is typing, so from now on the page follows, until the user scrolls. */
    | { typed: object }
    /** Where the user is typing, sent for each new version. `part` is how far into the line, from 0 to 1. */
    | { writing: { files: number[]; line: number; part: number } };

export type FromView =
    | { ready: object }
    | { files: { version: number; names: string[] } }
    | { jump: { file: number; line: number } }
    /** The source lines of what is selected in the PDF. */
    | { selected: { file: number; line: number }[] }
    | { link: string }
    /** The user wants the pages dark, or not. */
    | { dark: boolean }
    /** What can be seen now; for the log and the tests. */
    | { shown: Shown }
    | { failed: string };

export interface Shown {
    version: number;
    pages: number;
    /** The page in the middle, from 0. */
    page: number;
    /** Visible pages whose picture is up to date. */
    drawn: number[];
    /** Marked boxes: page, left, top, width and height in points. */
    marks: number[];
    zoom: number | null;
    dark: boolean;
    /** From getting the PDF until the visible pages were drawn. */
    milliseconds: number;
}

/** What the window needs to start. */
export interface Setup {
    glue: string;
    worker: string;
    wasm: string;
}

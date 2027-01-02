// Runs behind the PDF window and owns one version of a PDF. The code made by wasm-bindgen is put in front of this file.

interface Preview {
    pages(): Float32Array;
    paint(page: number, width: number): Picture | undefined;
    paint_part(page: number, whole: number, x: number, y: number, width: number, height: number): Picture | undefined;
    set_paper(color: Uint8Array): void;
    find(page: number, query: string): { areas: Float32Array; counts: Uint32Array; free(): void };
    outline(): { titles: string[]; levels: Uint8Array; pages: Uint32Array; tops: Float32Array; free(): void };
    read_sync(data: Uint8Array): string[];
    redirect(tex: number, files: string[], exact: Uint32Array, near: Uint32Array): string[];
    lines(files: Uint32Array, from: number, to: number): Float32Array;
    writing(files: Uint32Array, line: number, part: number): Float32Array;
    nearest(files: Uint32Array, line: number): Float32Array;
    at(page: number, x: number, y: number): { file: number; line: number; free(): void } | undefined;
    link(page: number, x: number, y: number): { url?: string; page: number; y: number; free(): void } | undefined;
    press(page: number, x: number, y: number): void;
    drag(page: number, x: number, y: number): Selection | undefined;
}

interface Picture {
    width: number;
    height: number;
    pixels: Uint8Array<ArrayBuffer>;
    free(): void;
}

interface Selection {
    marks: Float32Array;
    areas: Float32Array;
    text: string;
    files: Uint32Array;
    lines: Uint32Array;
    free(): void;
}

declare const wasm_bindgen: {
    initSync(from: { module: WebAssembly.Module }): void;
    Preview: new (pdf: Uint8Array) => Preview;
};

let preview: Preview;

/** What the window can ask for. */
const calls = {
    start: (module: WebAssembly.Module) => wasm_bindgen.initSync({ module }),
    open: (pdf: Uint8Array) => {
        preview = new wasm_bindgen.Preview(pdf);
        return [...preview.pages()];
    },
    paint: (page: number, width: number) => picture(preview.paint(page, width)),
    part: (page: number, whole: number, x: number, y: number, width: number, height: number) =>
        picture(preview.paint_part(page, whole, x, y, width, height)),
    paper: (color: number[]) => preview.set_paper(Uint8Array.from(color)),
    /** For each match its boxes. */
    find: (page: number, query: string) =>
        plain(preview.find(page, query), ({ areas, counts }) => {
            const flat = [...areas];
            return Array.from(counts, (count) => flat.splice(0, count * 5));
        }),
    outline: () =>
        plain(preview.outline(), ({ titles, levels, pages, tops }) =>
            titles.map((title, i) => ({ title, level: levels[i]!, page: pages[i]!, y: tops[i]! })),
        ),
    readSync: (data: Uint8Array) => preview.read_sync(data),
    redirect: (tex: number, files: string[], exact: number[], near: number[]) =>
        preview.redirect(tex, files, Uint32Array.from(exact), Uint32Array.from(near)),
    lines: (files: number[], from: number, to: number) => [...preview.lines(Uint32Array.from(files), from, to)],
    writing: (files: number[], line: number, part: number) => [...preview.writing(Uint32Array.from(files), line, part)],
    nearest: (files: number[], line: number) => [...preview.nearest(Uint32Array.from(files), line)],
    at: (page: number, x: number, y: number) => plain(preview.at(page, x, y), ({ file, line }) => ({ file, line })),
    link: (page: number, x: number, y: number) =>
        plain(preview.link(page, x, y), ({ url, page, y }) => ({ url, page, y })),
    press: (page: number, x: number, y: number) => preview.press(page, x, y),
    drag: (page: number, x: number, y: number) =>
        plain(preview.drag(page, x, y), ({ marks, areas, text, files, lines }) => ({
            marks: [...marks],
            areas: [...areas],
            text,
            lines: Array.from(files, (file, i) => ({ file, line: lines[i]! })),
        })),
};

type Calls = typeof calls;

/** Takes what is needed out of an object that lives in WebAssembly. */
function plain<T extends { free(): void }, U>(found: T | undefined, take: (found: T) => U): U | null {
    if (!found) {
        return null;
    }
    const taken = take(found);
    found.free();
    return taken;
}

function picture(found: Picture | undefined) {
    return plain(found, ({ width, height, pixels }) => ({ width, height, pixels: pixels.buffer }));
}

self.onmessage = ({ data }: MessageEvent<{ id: number; call: keyof Calls; args: never[] }>) => {
    try {
        const result = (calls[data.call] as (...args: never[]) => unknown)(...data.args);
        const buffer = (result as { pixels?: ArrayBuffer } | null | undefined)?.pixels;
        self.postMessage({ id: data.id, result }, { transfer: buffer ? [buffer] : [] });
    } catch (error) {
        // After a crash inside WebAssembly, nothing works any more
        self.postMessage({ id: data.id, error: String(error), dead: error instanceof WebAssembly.RuntimeError });
    }
};

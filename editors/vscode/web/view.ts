// The PDF window: shows the pages and passes on what the user does. Drawing and looking things up happen in a worker.

import type { FromView, Lines, Opened, Setup, ToView } from "../src/messages";

declare function acquireVsCodeApi(): {
    postMessage(message: FromView): void;
    getState(): { zoom: number | null; top: number; left: number } | undefined;
    setState(state: { zoom: number | null; top: number; left: number }): void;
};

/** Space around the pages, as in view.css. */
const GAP = 12;
/** CSS pixels per point at 100 %. */
const ACTUAL = 96 / 72;
const [SMALLEST, LARGEST] = [0.1, 10];
/** The most pixels in the picture of a whole page. If the page is larger, what is visible is drawn on top. */
const WHOLE = 6e6;
/** How many pages away from the visible ones pictures are kept. */
const KEEP = 4;

const vscode = acquireVsCodeApi();
const say = (message: FromView) => vscode.postMessage(message);
const byId = (id: string) => document.getElementById(id)!;
const setup = JSON.parse(byId("setup").textContent!) as Setup;
const scroller = byId("scroller");
const holder = byId("pages");

// The worker

interface Found<T> {
    marks: number[];
    areas: number[];
    text: string;
    lines: T[];
}
type Place = { file: number; line: number };
type Picture = { width: number; height: number; pixels: ArrayBuffer };

/** A worker and the version of the PDF it has. */
class Engine {
    readonly worker: Worker;
    private next = 0;
    private readonly waiting = new Map<number, { resolve(value: never): void; reject(error: Error): void }>();

    constructor(url: string, module: WebAssembly.Module) {
        this.worker = new Worker(url);
        this.worker.onmessage = ({ data }) => {
            const { resolve, reject } = this.waiting.get(data.id)!;
            this.waiting.delete(data.id);
            if (data.error !== undefined) {
                reject(Object.assign(new Error(data.error), { dead: data.dead }));
            } else {
                resolve(data.result as never);
            }
        };
        this.worker.onerror = (event) => say({ failed: `worker: ${event.message}` });
        void this.ask("start", [module]);
    }

    ask<T>(call: string, args: unknown[], transfer: Transferable[] = []): Promise<T> {
        return new Promise((resolve, reject) => {
            const id = this.next++;
            this.waiting.set(id, { resolve, reject });
            this.worker.postMessage({ id, call, args }, transfer);
        });
    }

    /** Ends it; nobody hears about what was still asked. */
    end(): void {
        this.worker.terminate();
        this.waiting.clear();
    }
}

const ready = (async () => {
    const [glue, worker, wasm] = await Promise.all([
        fetch(setup.glue).then((found) => found.text()),
        fetch(setup.worker).then((found) => found.text()),
        fetch(setup.wasm).then((found) => found.arrayBuffer()),
    ]);
    // A worker may only come from the same place as the page, which our files don't
    const url = URL.createObjectURL(new Blob([glue, "\n", worker], { type: "text/javascript" }));
    return { url, module: await WebAssembly.compile(wasm) };
})();

/** Started ahead of time, so that the next version doesn't have to wait. */
let spare: Promise<Engine> | undefined;
const prepare = () => (spare ??= ready.then(({ url, module }) => new Engine(url, module)));

// The pages

class Page {
    readonly div = document.createElement("div");
    /** The picture of the whole page: how wide it was asked for, and in which round. */
    whole: { canvas: HTMLCanvasElement; width: number; round: number } | undefined;
    /** What is visible of a page that is too large. */
    detail: { canvas: HTMLCanvasElement; want: Part; round: number } | undefined;
    /** Could not be drawn. */
    broken = 0;

    constructor(
        readonly number: number,
        public w: number,
        public h: number,
    ) {
        this.div.className = "page";
    }

    resize(): void {
        const pixel = window.devicePixelRatio;
        this.div.style.width = `${Math.round(this.w * scale * pixel) / pixel}px`;
        this.div.style.height = `${Math.round(this.h * scale * pixel) / pixel}px`;
    }

    /** How wide the page is on the screen, in real pixels. */
    full(): number {
        return Math.max(1, Math.round(this.w * scale * window.devicePixelRatio));
    }

    forget(): void {
        this.whole?.canvas.remove();
        this.detail?.canvas.remove();
        this.whole = this.detail = undefined;
    }
}

interface Part {
    whole: number;
    x: number;
    y: number;
    width: number;
    height: number;
}

let engine: Engine | undefined;
let version = 0;
/** Changes whenever all pages have to be drawn again. */
let round = 0;
/** The newest version that arrived; the one shown may be older. */
let newest = 0;
let pages: Page[] = [];
/** Null fits the width. */
let zoom = vscode.getState()?.zoom ?? null;
/** CSS pixels per point. */
let scale = ACTUAL;
let marks: number[] = [];
let selectedText = "";
/** Where the page was when the user last typed. It only follows as long as the user doesn't move it. */
let typedAt: number | undefined;
let arrived = 0;
let took = 0;

/** Gives every page its size. */
function arrange(): void {
    const widest = Math.max(1, ...pages.map((page) => page.w));
    const fit = (scroller.clientWidth - 2 * GAP) / widest;
    scale = zoom === null ? Math.max(0.05, fit) : zoom * ACTUAL;
    holder.style.setProperty("--scale", String(scale));
    pages.forEach((page) => page.resize());
    byId("zoom").textContent = `${Math.round((scale / ACTUAL) * 100)} %`;
}

/** The position on a page, in points, that is at this place in the window. */
function locate(x: number, y: number): { page: Page; x: number; y: number } | undefined {
    const at = pages.findLastIndex((page) => page.div.getBoundingClientRect().top <= y);
    const page = pages[Math.max(0, at)];
    if (!page) {
        return undefined;
    }
    const box = page.div.getBoundingClientRect();
    return { page, x: (x - box.left) / scale, y: (y - box.top) / scale };
}

/** Changes the sizes and keeps what is at this place in the window where it is. */
function keeping(x: number, y: number, change: () => void): void {
    const place = locate(x, y);
    change();
    if (place) {
        const box = place.page.div.getBoundingClientRect();
        scroller.scrollLeft += box.left + place.x * scale - x;
        scroller.scrollTop += box.top + place.y * scale - y;
    }
    draw();
}

function setZoom(to: number | null, x = scroller.clientWidth / 2, y = scroller.clientHeight / 2): void {
    zoom = to === null ? null : Math.min(LARGEST, Math.max(SMALLEST, to));
    keeping(x, y, arrange);
    remember();
}

const step = (by: number) => setZoom((scale / ACTUAL) * by);

/** The first and last visible page. */
function visible(): [number, number] {
    const high = scroller.clientHeight;
    const from = pages.findIndex((page) => page.div.getBoundingClientRect().bottom > 0);
    const to = pages.findLastIndex((page) => page.div.getBoundingClientRect().top < high);
    return [Math.max(0, from), Math.max(from, to)];
}

function middle(): number {
    return locate(0, scroller.clientHeight / 2)?.page.number ?? 0;
}

function turn(by: 1 | -1): void {
    const tops = pages.map((page) => page.div.offsetTop - GAP);
    const now = scroller.scrollTop;
    // Less than a pixel apart is the same place
    const to = by > 0 ? tops.find((top) => top > now + 1) : tops.findLast((top) => top < now - 1);
    if (to !== undefined) {
        scroller.scrollTop = to;
    }
}

// Drawing

let drawing: Engine | undefined;

/** Draws whatever is missing, one picture at a time and the most important first, until nothing is. */
function draw(): void {
    byId("page").textContent = pages.length > 0 ? `${middle() + 1} / ${pages.length}` : "";
    if (!engine || drawing === engine) {
        return;
    }
    const mine = (drawing = engine);
    void (async () => {
        while (mine === engine) {
            const next = missing();
            if (!next) {
                break;
            }
            await next(mine);
        }
        if (drawing === mine) {
            drawing = undefined;
        }
        if (mine === engine) {
            tell();
        }
    })();
}

/** The next thing to draw. */
function missing(): ((engine: Engine) => Promise<void>) | undefined {
    const [from, to] = visible();
    const now = middle();
    pages.forEach((page, i) => (i < from - KEEP || i > to + KEEP) && page.forget());
    const near = pages.slice(Math.max(0, from - 1), to + 2);
    const seen = (page: Page) => page.number >= from && page.number <= to;
    const order = (page: Page) => (seen(page) ? 0 : 1000) + Math.abs(page.number - now);
    near.sort((a, b) => order(a) - order(b));
    for (const page of near) {
        if (page.broken === round) {
            continue;
        }
        const most = Math.floor(Math.sqrt((WHOLE * page.w) / Math.max(1, page.h)));
        const width = Math.min(page.full(), most);
        if (page.whole?.round !== round || page.whole.width !== width) {
            return (engine) => drawWhole(engine, page, width);
        }
        const part = seen(page) && width < page.full() ? partOf(page) : undefined;
        if (part && (page.detail?.want !== part || page.detail.round !== round)) {
            return (engine) => drawPart(engine, page, part);
        }
        if (!part) {
            page.detail?.canvas.remove();
            page.detail = undefined;
        }
    }
    return undefined;
}

/** Which part of a large page to draw; the one it has if that still covers what is visible. */
function partOf(page: Page): Part | undefined {
    const pixel = window.devicePixelRatio;
    const box = page.div.getBoundingClientRect();
    const [wide, high] = [scroller.clientWidth, scroller.clientHeight];
    const whole = page.full();
    const tall = Math.round(page.h * scale * pixel);
    const cut = (more: number) => {
        const at = (value: number, most: number) => Math.round(Math.min(most, Math.max(0, value * pixel)));
        const x = at(-box.left - wide * more, whole);
        const y = at(-box.top - high * more, tall);
        const width = at(wide - box.left + wide * more, whole) - x;
        return { whole, x, y, width, height: at(high - box.top + high * more, tall) - y };
    };
    const seen = cut(0);
    if (seen.width === 0 || seen.height === 0) {
        return undefined;
    }
    const old = page.detail?.want;
    const holds =
        old?.whole === whole &&
        old.x <= seen.x &&
        old.y <= seen.y &&
        old.x + old.width >= seen.x + seen.width &&
        old.y + old.height >= seen.y + seen.height;
    // A bit more on all sides, so that scrolling doesn't draw again every time
    return holds ? old : cut(0.25);
}

function toCanvas({ width, height, pixels }: Picture, kind: string): HTMLCanvasElement {
    const canvas = document.createElement("canvas");
    canvas.className = kind;
    canvas.width = width;
    canvas.height = height;
    const image = new ImageData(new Uint8ClampedArray(pixels), width, height);
    canvas.getContext("2d", { alpha: false })!.putImageData(image, 0, 0);
    return canvas;
}

async function picture(engine: Engine, page: Page, call: string, args: number[]): Promise<Picture | undefined> {
    const mine = round;
    try {
        const found = await engine.ask<Picture | null>(call, args);
        if (found) {
            return mine === round ? found : undefined;
        }
    } catch (error) {
        say({ failed: `page ${page.number + 1}: ${error}` });
        if ((error as { dead?: boolean }).dead && bytes) {
            // The others can still be drawn
            page.broken = round;
            await revive();
            return undefined;
        }
    }
    page.broken = mine;
    return undefined;
}

async function drawWhole(engine: Engine, page: Page, width: number): Promise<void> {
    const mine = round;
    const found = await picture(engine, page, "paint", [page.number, width]);
    if (found) {
        const canvas = toCanvas(found, "whole");
        page.whole?.canvas.remove();
        page.div.prepend(canvas);
        page.whole = { canvas, width, round: mine };
    }
}

async function drawPart(engine: Engine, page: Page, want: Part): Promise<void> {
    const mine = round;
    const { whole, x, y, width, height } = want;
    const found = await picture(engine, page, "part", [page.number, whole, x, y, width, height]);
    if (found) {
        const canvas = toCanvas(found, "detail");
        const share = (value: number) => `${(value / whole) * page.w}px * var(--scale)`;
        canvas.style.left = `calc(${share(x)})`;
        canvas.style.top = `calc(${share(y)})`;
        canvas.style.width = `calc(${share(width)})`;
        canvas.style.height = `calc(${share(height)})`;
        page.detail?.canvas.remove();
        page.whole?.canvas.after(canvas);
        page.detail = { canvas, want, round: mine };
    }
}

function tell(): void {
    const [from, to] = visible();
    const drawn = pages.slice(from, to + 1).filter((page) => page.whole?.round === round);
    if (drawn.length > 0 && arrived > 0) {
        took = performance.now() - arrived;
        arrived = 0;
    }
    const numbers = drawn.map((page) => page.number);
    const pictures = { drawn: numbers, marks, zoom, dark: paper.length > 0, milliseconds: took };
    say({ shown: { version, pages: pages.length, page: middle(), ...pictures } });
}

// Opening

/** The PDF shown, to start again after a crash. */
let bytes: Uint8Array<ArrayBuffer> | undefined;
let sync: Uint8Array<ArrayBuffer> | null = null;
let lines: Lines | null = null;

async function take(pdf: Uint8Array<ArrayBuffer>): Promise<{ engine: Engine; sizes: number[] }> {
    const engine = await prepare();
    spare = undefined;
    try {
        const copy = pdf.slice();
        const sizes = await engine.ask<number[]>("open", [copy], [copy.buffer]);
        void engine.ask("paper", [paper]);
        return { engine, sizes };
    } catch (error) {
        engine.end();
        throw error;
    } finally {
        setTimeout(prepare, 300);
    }
}

async function open(message: Opened): Promise<void> {
    const start = performance.now();
    newest = message.version;
    let found;
    try {
        found = await take(message.pdf);
    } catch (error) {
        // It may be half-written; the next one will come. Until then, the old one stays
        say({ failed: String(error) });
        byId("error").hidden = pages.length > 0;
        byId("error").textContent = String(error);
        return;
    }
    if (message.version !== newest) {
        found.engine.end();
        return;
    }
    byId("error").hidden = true;
    engine?.end();
    ({ engine } = found);
    ({ version, pdf: bytes, sync, lines } = message);
    round++;
    arrived = start;
    const { sizes } = found;
    const first = pages.length === 0;
    for (let i = 0; i * 2 < sizes.length; i++) {
        const [w, h] = [sizes[i * 2]!, sizes[i * 2 + 1]!];
        if (pages[i]) {
            Object.assign(pages[i]!, { w, h });
        } else {
            pages.push(new Page(i, w, h));
            holder.append(pages[i]!.div);
        }
    }
    pages.splice(sizes.length / 2).forEach((page) => page.div.remove());
    arrange();
    const before = vscode.getState();
    if (first && before) {
        scroller.scrollTop = before.top;
        scroller.scrollLeft = before.left;
    }
    // The marks stay until we are told what they are now
    select([], "");
    draw();
    await readSync();
    await Promise.all([find(false), readOutline()]);
}

async function readSync(): Promise<void> {
    const mine = engine!;
    let names: string[] = [];
    if (sync) {
        try {
            names = await mine.ask<string[]>("readSync", [sync]);
            if (lines) {
                const last = (file: string) => file.split(/[\\/]/).at(-1);
                const { tex, files, exact, near } = lines;
                const at = names.findIndex((name) => last(name) === last(tex));
                names = at < 0 ? [] : await mine.ask<string[]>("redirect", [at, files, exact, near]);
            }
        } catch (error) {
            say({ failed: `SyncTeX: ${error}` });
        }
    }
    if (mine === engine) {
        say({ files: { version, names } });
    }
}

/** After a crash, the same PDF with a new worker. */
async function revive(): Promise<void> {
    const mine = version;
    const found = await take(bytes!);
    if (mine !== version) {
        return found.engine.end();
    }
    engine?.end();
    ({ engine } = found);
    drawing = undefined;
    setTimeout(draw);
    await readSync();
}

// Dark pages

/** The color of the paper (red, green, blue), or empty if pages are shown as they are. */
let paper: number[] = [];
let wantDark = false;

function colors(): void {
    const dark = /vscode-(dark|high-contrast)(?!-light)/.test(document.body.className);
    byId("dark").hidden = !dark;
    byId("dark").classList.toggle("on", wantDark);
    const canvas = document.createElement("canvas").getContext("2d")!;
    // This way the browser reads the color, however it is written
    canvas.fillStyle = getComputedStyle(document.body).getPropertyValue("--vscode-editor-background") || "#1e1e1e";
    canvas.fillRect(0, 0, 1, 1);
    const now = dark && wantDark ? [...canvas.getImageData(0, 0, 1, 1).data.slice(0, 3)] : [];
    if (String(now) === String(paper)) {
        return;
    }
    paper = now;
    holder.classList.toggle("dark", paper.length > 0);
    holder.style.setProperty("--paper", paper.length > 0 ? `rgb(${paper.join()})` : "white");
    round++;
    void engine?.ask("paper", [paper]);
    draw();
}

new MutationObserver(colors).observe(document.body, { attributes: true, attributeFilter: ["class"] });
byId("dark").addEventListener("click", () => say({ dark: !wantDark }));

// The outline

async function readOutline(): Promise<void> {
    type Entry = { title: string; level: number; page: number; y: number };
    const entries = (await engine?.ask<Entry[]>("outline", [])) ?? [];
    const rows = entries.map(({ title, level, page, y }) => {
        const row = document.createElement("button");
        row.textContent = title;
        row.title = title;
        row.style.paddingLeft = `${8 + level * 14}px`;
        row.addEventListener("click", () => goTo(page, y));
        return row;
    });
    byId("outline").replaceChildren(...rows);
    byId("contents").hidden = rows.length === 0;
    if (rows.length === 0) {
        byId("outline").hidden = true;
    }
}

function goTo(page: number, y: number): void {
    if (pages[page]) {
        scroller.scrollTop = pages[page]!.div.offsetTop + y * scale - GAP;
    }
}

byId("contents").addEventListener("click", () => {
    const outline = byId("outline");
    outline.hidden = !outline.hidden;
});

// Searching

const query = byId("query") as HTMLInputElement;
/** The boxes of each match, in the order of the pages. */
let matches: number[][] = [];
let match = 0;
let searching = 0;

/** Searches page by page. Goes to the first match from here on if `go`, otherwise stays at the same one. */
async function find(go: boolean): Promise<void> {
    const mine = ++searching;
    const text = byId("search").hidden ? "" : query.value;
    const from = middle();
    const found: number[][] = [];
    const asking = engine;
    for (let i = 0; text && i < pages.length && asking; i++) {
        found.push(...(await asking.ask<number[][]>("find", [i, text])));
        if (mine !== searching || asking !== engine) {
            return;
        }
    }
    matches = found;
    if (go) {
        match = Math.max(0, found.findIndex((boxes) => boxes[0]! >= from));
    }
    match = Math.min(match, Math.max(0, found.length - 1));
    showMatches(go);
}

function showMatches(go: boolean): void {
    boxes("match", matches.flat());
    boxes("here", matches[match] ?? []);
    byId("count").textContent = query.value ? `${matches.length > 0 ? match + 1 : 0} / ${matches.length}` : "";
    if (go && matches[match]) {
        reveal(matches[match]!);
    }
}

function nextMatch(by: 1 | -1): void {
    if (matches.length > 0) {
        match = (match + by + matches.length) % matches.length;
        showMatches(true);
    }
}

function openSearch(open: boolean): void {
    byId("search").hidden = !open;
    if (open) {
        query.select();
        query.focus();
    } else {
        scroller.focus();
    }
    void find(open);
}

query.addEventListener("input", () => void find(true));
query.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
        nextMatch(event.shiftKey ? -1 : 1);
    }
});
byId("find").addEventListener("click", () => openSearch(!!byId("search").hidden));
byId("before").addEventListener("click", () => nextMatch(-1));
byId("after").addEventListener("click", () => nextMatch(1));
byId("close").addEventListener("click", () => openSearch(false));

// Marks

function boxes(kind: string, flat: number[]): void {
    holder.querySelectorAll(`.${kind}`).forEach((old) => old.remove());
    for (let i = 0; i < flat.length; i += 5) {
        const box = document.createElement("div");
        box.className = kind;
        const [page, x, y, w, h] = flat.slice(i, i + 5) as [number, number, number, number, number];
        box.style.left = `calc(${x}px * var(--scale))`;
        box.style.top = `calc(${y}px * var(--scale))`;
        box.style.width = `calc(${w}px * var(--scale))`;
        box.style.height = `calc(${h}px * var(--scale))`;
        pages[page]?.div.append(box);
    }
}

function mark(flat: number[]): void {
    if (marks.length > 0 || flat.length > 0) {
        marks = flat;
        boxes("mark", flat);
    }
}

function select(areas: number[], text: string): void {
    selectedText = text;
    boxes("selected", areas);
}

/** Scrolls there if it can't be seen. */
function reveal(flat: number[]): void {
    const [number, x, y, w, h] = flat;
    const page = pages[number ?? -1];
    if (!page) {
        return;
    }
    const box = page.div.getBoundingClientRect();
    const [top, bottom] = [box.top + y! * scale, box.top + (y! + h!) * scale];
    if (top < GAP || bottom > scroller.clientHeight - GAP) {
        scroller.scrollTop += top - scroller.clientHeight / 3;
    }
    const [left, right] = [box.left + x! * scale, box.left + (x! + w!) * scale];
    if (right < GAP || left > scroller.clientWidth - GAP) {
        scroller.scrollLeft += left - GAP;
    }
}

/** Marks what the worker finds for this, unless there is something newer by then. */
let asked = 0;
async function markFound(call: string, args: unknown[], show: boolean): Promise<void> {
    const mine = ++asked;
    const found = await engine?.ask<number[]>(call, args);
    if (found && mine === asked) {
        select([], "");
        mark(found);
        if (show) {
            reveal(found);
        }
        tell();
    }
}

async function follow(files: number[], line: number, part: number): Promise<void> {
    const found = await engine?.ask<number[]>("writing", [files, line, part]);
    if (found && typedAt === scroller.scrollTop) {
        reveal(found);
        typedAt = scroller.scrollTop;
    }
}

window.addEventListener("message", ({ data }: MessageEvent<ToView>) => {
    if ("open" in data) {
        void open(data.open);
    } else if ("search" in data) {
        openSearch(true);
    } else if ("dark" in data) {
        wantDark = data.dark;
        colors();
    } else if ("mark" in data) {
        const { files, from, to, show } = data.mark;
        if (files.length > 0) {
            void markFound("lines", [files, from, to], show);
        } else {
            asked++;
            mark([]);
            tell();
        }
    } else if ("show" in data) {
        void markFound("nearest", [data.show.files, data.show.line], true);
    } else if ("typed" in data) {
        typedAt = scroller.scrollTop;
    } else {
        const { files, line, part } = data.writing;
        void follow(files, line, part);
    }
});

// The mouse

/** Asks the worker about the newest position only. */
function latest(ask: (event: MouseEvent) => Promise<void>): (event: MouseEvent) => void {
    let busy = false;
    let next: MouseEvent | undefined;
    return async (event) => {
        next = event;
        if (busy) {
            return;
        }
        busy = true;
        while (next) {
            const now: MouseEvent = next;
            next = undefined;
            // The worker may have been replaced while it was working
            await Promise.race([ask(now), new Promise((resolve) => setTimeout(resolve, 1000))]);
        }
        busy = false;
    };
}

let pressed: { x: number; y: number; moved: boolean } | undefined;

holder.addEventListener("mousedown", (event) => {
    const place = event.button === 0 ? locate(event.clientX, event.clientY) : undefined;
    if (!place || !engine) {
        return;
    }
    const at = [place.page.number, place.x, place.y];
    if (event.ctrlKey || event.metaKey || event.detail === 2) {
        pressed = undefined;
        void engine.ask<Place | null>("at", at).then((found) => found && say({ jump: found }));
        return;
    }
    pressed = { x: event.clientX, y: event.clientY, moved: false };
    void engine.ask("press", at);
    select([], "");
    if (marks.length > 0) {
        asked++;
        mark([]);
        say({ selected: [] });
        tell();
    }
});

const dragged = latest(async (event) => {
    const place = locate(event.clientX, event.clientY);
    if (!place || !engine) {
        return;
    }
    const mine = ++asked;
    const found = await engine.ask<Found<Place> | null>("drag", [place.page.number, place.x, place.y]);
    if (found && mine === asked) {
        const changed = String(found.marks) !== String(marks);
        select(found.areas, found.text);
        if (changed) {
            mark(found.marks);
            say({ selected: found.lines });
        }
    }
});

const hovered = latest(async (event) => {
    const place = locate(event.clientX, event.clientY);
    const link = place && (await engine?.ask("link", [place.page.number, place.x, place.y]));
    holder.classList.toggle("on-link", !!link);
});

window.addEventListener("mousemove", (event) => {
    wake();
    if (pressed && event.buttons & 1) {
        pressed.moved ||= Math.abs(event.clientX - pressed.x) + Math.abs(event.clientY - pressed.y) > 3;
        dragged(event);
    } else if (event.buttons === 0) {
        // Released outside the window
        pressed = undefined;
        hovered(event);
    }
});

window.addEventListener("mouseup", (event) => {
    const click = pressed && !pressed.moved ? locate(event.clientX, event.clientY) : undefined;
    pressed = undefined;
    if (!click || !engine) {
        return;
    }
    const at = [click.page.number, click.x, click.y];
    void engine.ask<{ url?: string; page: number; y: number } | null>("link", at).then((link) => {
        if (link?.url) {
            say({ link: link.url });
        } else if (link) {
            goTo(link.page, link.y);
        }
    });
});

document.addEventListener("copy", (event) => {
    if (selectedText) {
        event.clipboardData?.setData("text/plain", selectedText);
        event.preventDefault();
    }
});

// Moving around

function remember(): void {
    vscode.setState({ zoom, top: scroller.scrollTop, left: scroller.scrollLeft });
}

let later: number | undefined;
scroller.addEventListener("scroll", () => {
    draw();
    clearTimeout(later);
    later = window.setTimeout(remember, 300);
});

scroller.addEventListener(
    "wheel",
    (event) => {
        if (event.ctrlKey) {
            event.preventDefault();
            setZoom((scale / ACTUAL) * Math.exp(-event.deltaY / 400), event.clientX, event.clientY);
        }
    },
    { passive: false },
);

new ResizeObserver(() => pages.length > 0 && keeping(0, 0, arrange)).observe(scroller);

window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
        byId("outline").hidden = true;
        openSearch(false);
    }
    if (event.ctrlKey || event.metaKey || event.altKey || event.target === query) {
        return;
    }
    const keys: Record<string, () => void> = {
        "+": () => step(1.2),
        "=": () => step(1.2),
        "-": () => step(1 / 1.2),
        "0": () => setZoom(null),
        ArrowRight: () => turn(1),
        ArrowLeft: () => turn(-1),
    };
    const run = keys[event.key];
    if (run) {
        event.preventDefault();
        run();
    }
});

byId("previous").addEventListener("click", () => turn(-1));
byId("next").addEventListener("click", () => turn(1));
byId("smaller").addEventListener("click", () => step(1 / 1.2));
byId("larger").addEventListener("click", () => step(1.2));
byId("zoom").addEventListener("click", () => setZoom(null));

/** The buttons are only there while the mouse moves. */
let sleeping: number | undefined;
function wake(): void {
    byId("bar").classList.add("awake");
    clearTimeout(sleeping);
    sleeping = window.setTimeout(() => byId("bar").classList.remove("awake"), 1500);
}

window.addEventListener("focus", () => document.activeElement === document.body && scroller.focus());
void prepare();
say({ ready: {} });

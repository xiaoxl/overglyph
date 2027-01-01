// Maps between the web page and the source. q2 puts data-loc="file:line:column-line:column" on every block, which is
// used here to find the matching lines. q2's live preview keeps the text in a same-origin iframe and replaces elements
// in it on every update, so they are looked up again every time.
(() => {
  if (window.top !== window || window.__overglyph) return;
  const MARK = "data-overglyph";
  const send = (...parts) => window.ipc && window.ipc.postMessage(parts.join(" "));
  let marked = null;
  let quiet = 0;

  const page = () => {
    for (const frame of document.querySelectorAll("iframe")) {
      try {
        if (frame.contentDocument.querySelector("[data-loc]")) return frame.contentDocument;
      } catch {}
    }
    return document.querySelector("[data-loc]") ? document : null;
  };
  // First and last line and the file's number: 0 is the document itself. Included files have numbers that only mean
  // something once the program has recognized them. An end at the start of the next line doesn't include that line.
  const known = new Set([0]);
  const place = (element) => {
    const m = /^(\d+):(\d+):\d+-(\d+):(\d+)$/.exec(element.getAttribute("data-loc"));
    if (!m) return null;
    const [part, from, to] = [+m[1], +m[2], +m[3]];
    return [from, +m[4] <= 1 && to > from ? to - 1 : to, part];
  };
  const lines = (element) => {
    const at = place(element);
    return at && known.has(at[2]) ? at : null;
  };
  // Shows the program some content from every included file.
  let told = "[]";
  const tell = (doc) => {
    const samples = new Map();
    for (const e of doc.querySelectorAll("[data-loc]")) {
      const at = place(e);
      if (!at || !at[2]) continue;
      if (!samples.has(at[2])) samples.set(at[2], []);
      const some = samples.get(at[2]);
      const text = some.length < 4 ? e.textContent.trim().slice(0, 200) : "";
      if (text || !some.length) some.push([at[2], at[0], at[1], text]);
    }
    const text = JSON.stringify([...samples.values()].flat());
    if (text !== told) send("parts", (told = text));
  };
  // The innermost blocks, not the larger ones around them.
  const blocks = (doc, wanted) => {
    const found = [...doc.querySelectorAll("[data-loc]")].filter((e) => lines(e) && wanted(e));
    const outer = new Set();
    for (const e of found) for (let up = e.parentElement; up; up = up.parentElement) outer.add(up);
    return found.filter((e) => !outer.has(e));
  };
  // What scrolls may be an inner layer rather than the whole page.
  const scroller = (doc) => {
    for (let e = doc.querySelector("[data-loc]"); e; e = e.parentElement) {
      if (e.scrollHeight > e.clientHeight && /auto|scroll/.test(doc.defaultView.getComputedStyle(e).overflowY)) return e;
    }
    return doc.scrollingElement;
  };
  const scroll = (doc, top) => {
    quiet = Date.now() + 400;
    scroller(doc).scrollBy({ top, behavior: "instant" });
  };

  const mark = (show) => {
    const doc = page();
    if (!doc) return;
    for (const e of doc.querySelectorAll(`[${MARK}]`)) e.removeAttribute(MARK);
    if (!marked) return;
    if (!doc.getElementById("overglyph-style")) {
      const style = doc.createElement("style");
      style.id = "overglyph-style";
      style.textContent = `[${MARK}]{background:rgba(250,204,21,.3)!important;border-radius:2px}`;
      doc.head.append(style);
    }
    const found = blocks(doc, (e) => {
      const [from, to, part] = lines(e);
      return marked[0].includes(part) && from <= marked[2] && to >= marked[1];
    });
    for (const e of found) e.setAttribute(MARK, "");
    if (!show || !found.length) return;
    const [first, last] = [found[0].getBoundingClientRect(), found[found.length - 1].getBoundingClientRect()];
    const height = doc.defaultView.innerHeight;
    if (first.top < 0 || Math.min(last.bottom, first.top + height / 2) > height) scroll(doc, first.top - height / 4);
  };

  // This line of this file is at the top of the editor.
  const align = (part, line) => {
    const doc = page();
    if (!doc) return;
    const all = blocks(doc, (e) => lines(e)[2] === part).map((e) => [lines(e)[0], e.getBoundingClientRect().top]);
    all.sort((a, b) => a[0] - b[0]);
    const next = all.findIndex(([from]) => from > line);
    const [at, after] = [all[(next < 0 ? all.length : next) - 1], all[next]];
    if (!at) return scroll(doc, part && after ? after[1] - 8 : -scroller(doc).scrollTop);
    const share = after ? (line - at[0]) / (after[0] - at[0]) : 0;
    scroll(doc, at[1] + (after ? (after[1] - at[1]) * share : 0) - 8);
  };

  const listen = (doc) => {
    if (doc.__overglyph) return;
    doc.__overglyph = true;
    let had = false;
    doc.addEventListener("selectionchange", () => {
      const selection = doc.getSelection();
      if (!selection.rangeCount || selection.isCollapsed) {
        if (had) send("select");
        had = false;
        return;
      }
      const range = selection.getRangeAt(0);
      const found = blocks(doc, (e) => {
        if (!range.intersectsNode(e)) return false;
        // Only touching the edge, without selecting any text inside, doesn't count.
        const inside = doc.createRange();
        inside.selectNodeContents(e);
        if (range.compareBoundaryPoints(Range.START_TO_START, inside) > 0) {
          inside.setStart(range.startContainer, range.startOffset);
        }
        if (range.compareBoundaryPoints(Range.END_TO_END, inside) < 0) {
          inside.setEnd(range.endContainer, range.endOffset);
        }
        return inside.toString().trim() !== "";
      }).map(lines);
      if (!found.length) return;
      had = true;
      const parts = new Map();
      for (const [from, to, part] of found) {
        const old = parts.get(part) || [from, to];
        parts.set(part, [Math.min(old[0], from), Math.max(old[1], to)]);
      }
      send("select", ...[...parts].flat(2));
    });
    const jump = (event) => {
      const at = event.target.closest && event.target.closest("[data-loc]");
      if (at && lines(at)) send("jump", lines(at)[2], lines(at)[0]);
    };
    doc.addEventListener("dblclick", jump);
    doc.addEventListener("click", (event) => (event.ctrlKey || event.metaKey) && jump(event));
    let waiting = false;
    doc.addEventListener("scroll", () => {
      if (waiting || Date.now() < quiet) return;
      waiting = true;
      setTimeout(() => {
        waiting = false;
        if (Date.now() < quiet) return;
        const seen = blocks(doc, (e) => e.getBoundingClientRect().bottom > 0);
        if (!seen.length) return;
        // Of the file whose content is at the top; notes at the side and the like may come first
        const all = seen.map(lines).filter((at) => at[2] === lines(seen[0])[2]);
        send("scroll", all[0][2], Math.min(...all.map((at) => at[0])));
      }, 60);
    }, { passive: true, capture: true });
    // After the preview updates the elements are new; mark them again.
    let changed = 0;
    new MutationObserver(() => {
      clearTimeout(changed);
      changed = setTimeout(() => {
        tell(doc);
        if (marked) mark(false);
      }, 50);
    }).observe(doc.body, { childList: true, subtree: true });
    tell(doc);
    if (marked) mark(true);
  };
  setInterval(() => {
    const doc = page();
    if (doc) listen(doc);
  }, 300);

  window.__overglyph = {
    mark(parts, from, to, show) {
      marked = from ? [parts, from, to] : null;
      mark(show);
    },
    know(parts) {
      known.clear();
      for (const part of [0, ...parts]) known.add(part);
    },
    align,
  };
})();

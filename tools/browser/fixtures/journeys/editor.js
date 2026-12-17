"use strict";

run(async () => {
    node("h1", "Observing notes");
    const article = node("article", "");
    const paragraph = node("p", "Friday. ", article);
    paragraph.contentEditable = "true";
    const select = (start, first, end, last) => {
        const range = new Range();
        range.setStart(start, first);
        range.setEnd(end, last);
        const selected = getSelection();
        selected.removeAllRanges();
        selected.addRange(range);
        return range;
    };
    const lead = "Friday. ";
    const phrase = "The evening sky";
    await check("edit-type", async () => {
        paragraph.focus();
        select(paragraph.firstChild, lead.length, paragraph.firstChild, lead.length);
        await input(paragraph, "edit-type", () => paragraph.textContent.endsWith(phrase));
        equal(paragraph.textContent, lead + phrase);
        const caret = getSelection();
        assert(caret.isCollapsed && paragraph.contains(caret.focusNode), "Lost the caret");
        const before = new Range();
        before.setStart(paragraph, 0);
        before.setEnd(caret.focusNode, caret.focusOffset);
        equal(before.toString(), lead + phrase);
    });
    await check("edit-undo", async () => {
        const initial = paragraph.textContent;
        await input(paragraph, "edit-undo", () => paragraph.textContent !== initial);
        assert(paragraph.textContent.startsWith(lead), "Undo dropped the preceding text");
        await input(paragraph, "edit-redo", () => paragraph.textContent === initial);
        equal(paragraph.textContent, lead + phrase);
    });
    const direction = node("p", "", article);
    direction.contentEditable = "true";
    direction.innerHTML = "Face <span>so</span><em>uth</em> tonight.";
    await check("edit-range", async () => {
        direction.focus();
        const range = select(direction.children[0].firstChild, 0, direction.children[1].firstChild, 3);
        equal(range.toString(), "south");
        await input(direction, "edit-range", () => direction.textContent.includes("north"));
        equal(direction.textContent, "Face north tonight.");
    });
    const text = node("p", "Check the bright star near the ridge.", article);
    await check("edit-strong", async () => {
        const range = select(text.firstChild, 10, text.firstChild, 21);
        range.surroundContents(document.createElement("strong"));
        const saved = new DOMParser().parseFromString(text.outerHTML, "text/html");
        equal(saved.querySelector("strong").textContent, "bright star");
    });
    await check("edit-list", async () => {
        const list = node("ul", "", article);
        node("li", "Close the dome", list);
        const item = node("li", "Check the lens ", list);
        const done = node("input", "", item);
        done.type = "checkbox";
        done.click();
        list.prepend(item);
        assert(list.firstChild.querySelector("input").checked, "Reordering cleared the check mark");
    });
    await check("edit-link", async () => {
        const link = node("a", "Star chart", text);
        link.setAttribute("href", "charts/star");
        equal(link.href, location.origin + "/charts/star");
    });
    await check("edit-quote", async () => {
        const original = text.innerHTML;
        const range = select(text.firstChild, 6, text.querySelector("strong").firstChild, 11);
        const quote = node("blockquote", "");
        quote.append(range.cloneContents());
        equal([quote.textContent, text.innerHTML], ["the bright star", original]);
    });
    await check("edit-shadow", async () => {
        customElements.define("report-title", class extends HTMLElement {
            constructor() {
                super();
                this.attachShadow({mode: "open"}).append(document.createElement("input"));
            }
        });
        const title = node("report-title", "");
        const field = title.shadowRoot.firstChild;
        let seen;
        title.addEventListener("input", e => { if (e.target === title && e.composed) seen = field.value; });
        await input(field, "edit-shadow", () => field.value === "Observations", title);
        equal(seen, "Observations");
    });
    await check("edit-export", async () => {
        const copy = article.textContent + " · 三月";
        const reader = new FileReader();
        const ready = nextEvent(reader, "load");
        reader.readAsText(new Blob([copy], {type: "text/plain;charset=UTF-8"}));
        await ready;
        equal(reader.result, copy);
    });
    await check("edit-save", async () => {
        const before = article.textContent;
        await api("/note", {html: article.innerHTML});
        article.replaceChildren();
        const [note] = await api("/note");
        article.innerHTML = note.html;
        equal([article.textContent, article.querySelector("strong").textContent], [before, "bright star"]);
    });
});

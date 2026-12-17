"use strict";

run(async () => {
    node("h1", "Night watch");
    const log = node("article", "");
    const alerts = node("small", "");
    const field = node("textarea", "");
    const text = "Wind from the west";
    const channel = entry => api("/channel", entry);
    let last = 0, muted = false;
    async function read() {
        const response = await fetch("/stream?start=" + last);
        const stream = response.body.getReader();
        const decoder = new TextDecoder();
        let pending = "";
        for (;;) {
            const {value, done} = await stream.read();
            if (done) break;
            const lines = (pending + decoder.decode(value, {stream: true})).split("\n");
            pending = lines.pop();
            for (const line of lines) {
                const split = line.indexOf(" ");
                const sequence = Number(line.slice(0, split));
                equal(sequence, last + 1);
                node("p", line.slice(split + 1), log).dataset.sequence = sequence;
                if (!muted) alerts.textContent = "Latest update " + sequence;
                last = sequence;
            }
        }
        equal(pending, "");
    }
    await check("chat-stream", async () => {
        await read();
        equal(Array.from(log.children, item => item.textContent), ["Sunset at 18:20", "Windy tonight"]);
    });
    await check("chat-send", async () => {
        await input(field, "chat-send", () => field.value === text);
        await channel({text: field.value});
        const saved = await channel();
        equal(saved.posts, [{text, id: 0}]);
        node("p", saved.posts[0].text, log).id = "first";
    });
    await check("chat-reaction", async () => {
        await channel({reaction: "agree"});
        const second = await frame("/blank");
        const room = await (await second.contentWindow.fetch("/channel")).json();
        equal(room.reactions, 1);
        second.remove();
    });
    await check("chat-mention", async () => {
        field.value = "Thanks  for the note.";
        field.setSelectionRange(7, 7);
        field.setRangeText("@team", 7, 7, "end");
        equal(field.selectionStart, 12);
        equal(field.value, "Thanks @team for the note.");
    });
    await check("chat-reply", async () => {
        await channel({text: field.value, parent: 0});
        const {posts} = await channel();
        const reply = node("blockquote", posts[1].text, log);
        const jump = node("a", " Show parent", reply);
        jump.href = "#first";
        const moved = nextEvent(window, "hashchange");
        jump.click();
        await moved;
        equal($(location.hash).textContent, posts[posts[1].parent].text);
    });
    await check("chat-edit", async () => {
        await channel({id: 0, text: "Wind from the east", revision: 2});
        const updated = (await channel()).posts[0];
        $("#first").textContent = updated.text;
        equal([$("#first").textContent, updated.revision], ["Wind from the east", 2]);
    });
    await check("chat-mark", async () => {
        log.style = "height: 140px; overflow-y: scroll";
        const divider = node("strong", "Unread", log);
        const note = node("p", "Clouds at the pass", log);
        divider.scrollIntoView({block: "start"});
        await paint();
        const port = log.getBoundingClientRect();
        if (note.getBoundingClientRect().bottom <= port.bottom) note.dataset.read = "yes";
        assert(log.scrollTop > 0 && divider.getBoundingClientRect().top >= port.top, "The divider left the list");
        equal(note.dataset.read, "yes");
    });
    await check("chat-preview", async () => {
        const link = node("a", "Ridge view");
        link.href = "/ridge.svg";
        const preview = node("img", "");
        preview.src = link.href;
        await preview.decode();
        equal([preview.naturalWidth, preview.naturalHeight], [156, 64]);
    });
    await check("chat-reconnect", async () => {
        await read();
        equal(Array.from(log.querySelectorAll("[data-sequence]"), el => el.dataset.sequence), ["1", "2", "3", "4"]);
        equal(log.lastElementChild.textContent, "Open the dome");
    });
    await check("chat-mute", async () => {
        muted = true;
        const previous = alerts.textContent;
        await read();
        equal([last, log.lastElementChild.textContent, alerts.textContent], [6, "All clear", previous]);
    });
});

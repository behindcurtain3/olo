"use strict";

run(async () => {
    const label = "Fjäll 8";
    await check("text-roundtrip", async () => {
        const note = {text: "朝の空 · مسح · वर्षा · Jo\u0301 · 🌒"};
        await api("/note", note);
        const [saved] = await api("/note");
        node("p", saved.text);
        equal(Array.from(saved.text), Array.from(note.text));
    });
    await check("text-direction", async () => {
        const list = node("p", "Observers ");
        const names = ["دانا", "Camila"].map(name => node("bdi", name, list));
        equal(names.map(name => getComputedStyle(name).direction), ["rtl", "ltr"]);
        assert(names[0].getBoundingClientRect().right <= names[1].getBoundingClientRect().left);
    });
    await check("text-ranges", async () => {
        const lines = node("p", "Morning sun\nEvening breeze");
        lines.style.whiteSpace = "pre-line";
        const range = document.createRange();
        range.setStart(lines.firstChild, 8);
        range.setEnd(lines.firstChild, 19);
        getSelection().removeAllRanges();
        getSelection().addRange(range);
        equal(getSelection().toString(), "sun\nEvening");
        const parts = Array.from(range.getClientRects()).filter(r => r.width > 0 && r.height > 0);
        assert(parts.length >= 2 && parts[0].bottom <= parts.at(-1).top + 1, "Selection stayed on one line");
    });
    await check("text-grapheme", async () => {
        const name = "E\u0301va👩🏽‍🚀";
        const text = node("p", name).firstChild;
        const steps = [];
        for (const {index, segment} of new Intl.Segmenter("fr", {granularity: "grapheme"}).segment(name)) {
            getSelection().setBaseAndExtent(text, index, text, index + segment.length);
            steps.push(getSelection().toString());
        }
        equal(steps, ["E\u0301", "v", "a", "👩🏽‍🚀"]);
        getSelection().removeAllRanges();
    });
    await check("text-sort", async () => {
        const sorted = ["Zirndorf", "Bonn", "Ährenfeld", "Dresden"].sort(new Intl.Collator("de").compare);
        node("p", sorted.join(", "));
        equal(sorted, ["Ährenfeld", "Bonn", "Dresden", "Zirndorf"]);
    });
    await check("text-date", async () => {
        const time = Date.UTC(2025, 0, 1, 19);
        const local = zone => new Intl.DateTimeFormat("en-GB", {
            timeZone: zone, hour: "2-digit", minute: "2-digit", day: "2-digit", month: "2-digit", year: "numeric"
        });
        const times = ["Asia/Tokyo", "Europe/London"].map(zone => {
            const formatter = local(zone);
            node("p", zone + " " + formatter.format(time));
            const parts = Object.fromEntries(formatter.formatToParts(time).map(p => [p.type, p.value]));
            return [parts.day, parts.hour];
        });
        equal(times, [["02", "04"], ["01", "19"]]);
    });
    await check("text-number", async () => {
        const measured = ["de", "en"].map(lang => new Intl.NumberFormat(lang).format(15.8));
        node("p", measured.join(" / "));
        equal(measured, ["15,8", "15.8"]);
    });
    await check("text-vertical", async () => {
        const legend = node("p", "気温図");
        legend.lang = "ja";
        legend.style.writingMode = "vertical-rl";
        const range = new Range();
        const glyphs = Array.from(legend.textContent, (_, i) => {
            range.setStart(legend.firstChild, i);
            range.setEnd(legend.firstChild, i + 1);
            return range.getBoundingClientRect();
        });
        for (let i = 1; i < glyphs.length; i++) {
            const prev = glyphs[i - 1], next = glyphs[i];
            assert(next.top > prev.top && Math.abs(next.x - prev.x) < 1, "Legend glyph rectangles " + JSON.stringify(glyphs.map(g => [g.x, g.y, g.width, g.height])));
        }
    });
    await check("text-font", async () => {
        const figure = node("figure", "");
        const chart = node("canvas", "", figure);
        chart.width = 120;
        chart.height = 24;
        const caption = node("span", label, figure);
        const font = "16px sans-serif";
        caption.style.font = font;
        const ctx = chart.getContext("2d");
        ctx.font = font;
        await document.fonts.ready;
        ctx.fillText(label, 0, 18);
        const advance = ctx.measureText(label).width;
        const actual = caption.getBoundingClientRect().width;
        assert(actual > 0 && actual <= chart.width && Math.abs(advance - actual) < 2,
            "Label widths were " + advance + " and " + actual);
    });
    await check("text-form", async () => {
        const prompt = node("label", "Observer");
        const field = node("input", "");
        prompt.htmlFor = field.id = "observer";
        equal(field.labels[0].innerText, "Observer");
        prompt.click();
        assert(document.activeElement === field, "Label did not focus the name field");
    });
});

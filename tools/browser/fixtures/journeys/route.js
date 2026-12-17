"use strict";

run(async () => {
    node("h1", "Star charts");
    await check("route-relative", async () => {
        const view = await frame("/chapter/start");
        const loaded = nextEvent(view, "load");
        view.contentDocument.querySelector("a").click();
        await loaded;
        equal([view.contentWindow.location.pathname, view.contentDocument.title], ["/guide/sky", "Sky map"]);
    });
    await check("route-query", async () => {
        const view = await frame("/blank", "catalog");
        const form = node("form", "");
        form.action = "/blank";
        form.target = "catalog";
        for (const value of ["Moon & Sun", "M+1, 5%"]) {
            const field = node("input", "", form);
            field.name = "item";
            field.value = value;
        }
        const loaded = nextEvent(view, "load");
        form.requestSubmit();
        await loaded;
        const values = new URL(view.contentWindow.location.href).searchParams;
        equal(values.getAll("item"), ["Moon & Sun", "M+1, 5%"]);
    });
    await check("route-redirect", async () => {
        const response = await fetch("/chapter/first");
        assert(response.redirected);
        equal(new URL(response.url).pathname, "/guide/sky");
        assert((await response.text()).includes("Spring sky"));
    });
    for (const [step, expected] of [["post", ["GET", ""]], ["replay", ["POST", "Map 14"]]]) {
        await check("route-" + step, async () => {
            const receipt = await fetch("/" + step, {method: "POST", body: "Map 14"});
            assert(receipt.redirected && receipt.url.endsWith("/receipt"));
            equal(await receipt.json(), expected);
        });
    }
    await check("route-anchor", async () => {
        const link = node("a", "Deep sky");
        link.href = "#autumn";
        node("section", "Summer sky").style.height = "140vh";
        const section = node("h2", "Autumn sky");
        section.id = "autumn";
        const moved = nextEvent(window, "hashchange");
        link.click();
        await moved;
        await paint();
        const label = section.getBoundingClientRect();
        assert(location.hash === "#autumn" && label.top >= 0 && label.bottom <= innerHeight);
    });
    const current = node("p", "");
    addEventListener("popstate", event => current.textContent = event.state?.chart || "");
    await check("route-history", async () => {
        history.pushState({chart: "Star field"}, "", "/chart/1");
        history.pushState({chart: "Crater"}, "", "/chart/2");
        const arrived = nextEvent(window, "popstate");
        history.back();
        await arrived;
        equal([location.pathname, current.textContent], ["/chart/1", "Star field"]);
    });
    await check("route-forward", async () => {
        const arrived = nextEvent(window, "popstate");
        history.forward();
        await arrived;
        equal([history.state.chart, current.textContent, location.pathname], ["Crater", "Crater", "/chart/2"]);
    });
    await check("route-frame", async () => {
        const child = await frame("/blank");
        const message = nextEvent(window, "message");
        child.contentWindow.location.replace(station + "/satellite");
        const event = await message;
        equal([event.origin, ...event.data], [station, station, "West"]);
        assert(event.source === child.contentWindow);
    });
    await check("route-popup", async () => {
        const map = await frame("/blank", "map");
        const notes = await frame("/blank");
        const link = node("a", "Sky map", notes.contentDocument.body);
        link.href = "/guide/sky";
        link.target = "map";
        const here = location.href;
        const loaded = nextEvent(map, "load");
        link.click();
        await loaded;
        equal([location.href, map.contentDocument.title, notes.contentDocument.title],
              [here, "Sky map", "Observation log"]);
    });
});
